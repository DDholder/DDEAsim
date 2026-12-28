//! Controlled C-Block build configuration, path/define/option validation,
//! transitive `#include "..."` closure scanner, deterministic cache key,
//! compiler toolchain invocation (`debug` `-O0 -g` / `release` `-O2`),
//! and ABI descriptor metadata (A4c, V04, V06 G3).

use crate::{Diagnostic, Result, model_diff::is_safe_relative_path};
use ddea_project::sha256;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub const ALLOWED_EXTRA_OPTIONS: &[&str] = &[
    "-std=c11", "-std=c99", "-Wall", "-Wextra", "-Werror", "-fPIC", "/TC", "/std:c11", "/W3", "/W4",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CBlockToolchain {
    #[default]
    Auto,
    Clang,
    Msvc,
}

impl CBlockToolchain {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Clang => "clang",
            Self::Msvc => "msvc",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CBlockBuildProfile {
    #[default]
    Debug,
    Release,
}

impl CBlockBuildProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::Release => "release",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CBlockBuildConfig {
    pub sources: Vec<String>,
    pub include_dirs: Vec<String>,
    pub defines: Vec<String>,
    pub extra_options: Vec<String>,
    pub toolchain: CBlockToolchain,
    pub profile: CBlockBuildProfile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HashedProjectFile {
    pub relative_path: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransitiveHeaderClosure {
    pub sources: Vec<HashedProjectFile>,
    pub headers: Vec<HashedProjectFile>,
    pub generated_interface: Option<HashedProjectFile>,
    pub closure_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CBlockBuildPlan {
    pub cache_key: String,
    pub closure: TransitiveHeaderClosure,
    pub resolved_toolchain: String,
    pub profile: CBlockBuildProfile,
    pub architecture: String,
    pub compiler_flags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CBlockAbiMetadata {
    pub has_ddea_init: bool,
    pub has_ddea_step: bool,
    pub has_ddea_terminate: bool,
    pub has_ddea_descriptor: bool,
    pub expected_abi_version: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CBlockCompileResult {
    pub ok: bool,
    pub profile: CBlockBuildProfile,
    pub toolchain: String,
    pub compiler_digest: String,
    pub cache_key: String,
    pub closure_digest: String,
    pub dll_path: Option<PathBuf>,
    pub dll_sha256: Option<String>,
    pub symbol_path: Option<PathBuf>,
    pub has_debug_symbols: bool,
    pub abi_metadata: Option<CBlockAbiMetadata>,
    pub compiler_output: String,
    pub diagnostics: Vec<Diagnostic>,
}

/// Validate `^[A-Za-z_][A-Za-z0-9_]*(=[A-Za-z0-9_.\-+]+)?$` without regex crate.
pub fn is_valid_c_define(def: &str) -> bool {
    let (name, val) = match def.split_once('=') {
        Some((n, v)) => (n, Some(v)),
        None => (def, None),
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    if let Some(v) = val {
        if v.is_empty() {
            return false;
        }
        if !v
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '+'))
        {
            return false;
        }
    }
    true
}

pub fn check_no_reparse_point(root: &Path, rel: &str) -> Result<PathBuf> {
    if !is_safe_relative_path(rel) {
        return Err(Diagnostic::new(
            "cblock.unsafe_path",
            format!("Unsafe project-relative path '{rel}'"),
        ));
    }
    let norm = rel.replace('\\', "/");
    let mut cur = root.to_path_buf();
    for part in norm.split('/') {
        cur.push(part);
        let meta = fs::symlink_metadata(&cur).map_err(|e| {
            Diagnostic::new(
                "cblock.missing_file",
                format!("Cannot access '{}': {e}", cur.display()),
            )
        })?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(Diagnostic::new(
                    "cblock.unsafe_path",
                    format!("Path '{}' crosses a reparse point", cur.display()),
                ));
            }
        }
        #[cfg(unix)]
        if meta.is_symlink() {
            return Err(Diagnostic::new(
                "cblock.unsafe_path",
                format!("Path '{}' crosses a symlink", cur.display()),
            ));
        }
    }
    Ok(cur)
}

/// Validate `CBlockBuildConfig` (`safe_path` on `sources`/`includeDirs`/`generatedInterface`,
/// macro define syntax, and strict allowlist on `extraOptions`).
pub fn validate_cblock_build_config(
    root: &Path,
    config: &CBlockBuildConfig,
    generated_interface: Option<&str>,
) -> Result<()> {
    if config.sources.is_empty() {
        return Err(Diagnostic::new(
            "cblock.no_sources",
            "At least one C source file is required",
        )
        .at("/sources"));
    }
    for (i, src) in config.sources.iter().enumerate() {
        if !is_safe_relative_path(src) {
            return Err(Diagnostic::new(
                "cblock.unsafe_path",
                format!("Unsafe C source path '{src}'"),
            )
            .at(format!("/sources/{i}")));
        }
        let full = check_no_reparse_point(root, src)?;
        if !full.is_file() {
            return Err(Diagnostic::new(
                "cblock.missing_file",
                format!("C source file not found: '{src}'"),
            )
            .at(format!("/sources/{i}")));
        }
    }
    for (i, dir) in config.include_dirs.iter().enumerate() {
        if !is_safe_relative_path(dir) {
            return Err(Diagnostic::new(
                "cblock.unsafe_path",
                format!("Unsafe include directory '{dir}'"),
            )
            .at(format!("/includeDirs/{i}")));
        }
        let full = check_no_reparse_point(root, dir)?;
        if !full.is_dir() {
            return Err(Diagnostic::new(
                "cblock.missing_include_dir",
                format!("Include directory not found: '{dir}'"),
            )
            .at(format!("/includeDirs/{i}")));
        }
    }
    if let Some(gi) = generated_interface {
        if !is_safe_relative_path(gi) {
            return Err(Diagnostic::new(
                "cblock.unsafe_path",
                format!("Unsafe generatedInterface path '{gi}'"),
            )
            .at("/generatedInterface"));
        }
        let full = check_no_reparse_point(root, gi)?;
        if !full.is_file() {
            return Err(Diagnostic::new(
                "cblock.missing_file",
                format!("Generated interface header not found: '{gi}'"),
            )
            .at("/generatedInterface"));
        }
    }
    for (i, def) in config.defines.iter().enumerate() {
        if !is_valid_c_define(def) {
            return Err(Diagnostic::new(
                "cblock.invalid_define",
                format!("Invalid C preprocessor define '{def}'"),
            )
            .at(format!("/defines/{i}")));
        }
    }
    for (i, opt) in config.extra_options.iter().enumerate() {
        if !ALLOWED_EXTRA_OPTIONS.contains(&opt.as_str()) {
            return Err(Diagnostic::new(
                "cblock.disallowed_option",
                format!(
                    "Disallowed compiler option '{opt}'; permitted: {}",
                    ALLOWED_EXTRA_OPTIONS.join(", ")
                ),
            )
            .at(format!("/extraOptions/{i}")));
        }
    }
    Ok(())
}

enum IncludeDirective {
    Quoted(String),
    Angle(String),
}

fn strip_c_comments_preserving_lines(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_string = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                let next_ch = text[i..].chars().next().unwrap();
                out.push(next_ch);
                i += next_ch.len_utf8();
                continue;
            }
            if b == b'"' {
                in_string = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push('"');
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            out.push_str("  ");
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    out.push_str("  ");
                    i += 2;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                i += 1;
            }
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn extract_include_directives(text: &str) -> Vec<IncludeDirective> {
    let cleaned = strip_c_comments_preserving_lines(text);
    let mut out = Vec::new();
    for line in cleaned.lines() {
        let s = line.trim_start();
        let Some(after_hash) = s.strip_prefix('#') else {
            continue;
        };
        let after_hash = after_hash.trim_start();
        let Some(after_inc) = after_hash.strip_prefix("include") else {
            continue;
        };
        if after_inc
            .chars()
            .next()
            .is_some_and(|c| !c.is_ascii_whitespace() && c != '"' && c != '<')
        {
            continue;
        }
        let after_inc = after_inc.trim_start();
        if let Some(rest) = after_inc.strip_prefix('"')
            && let Some((inc, _)) = rest.split_once('"')
        {
            let inc = inc.trim();
            if !inc.is_empty() {
                out.push(IncludeDirective::Quoted(inc.replace('\\', "/")));
            }
        } else if let Some(rest) = after_inc.strip_prefix('<')
            && let Some((inc, _)) = rest.split_once('>')
        {
            let inc = inc.trim();
            if !inc.is_empty() {
                out.push(IncludeDirective::Angle(inc.replace('\\', "/")));
            }
        }
    }
    out
}

fn normalize_rel_components(base_dir_rel: Option<&str>, inc: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    if let Some(b) = base_dir_rel {
        for p in b.split('/').filter(|s| !s.is_empty()) {
            parts.push(p);
        }
    }
    let norm_inc = inc.replace('\\', "/");
    for seg in norm_inc.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    is_safe_relative_path(&joined).then_some(joined)
}

fn resolve_include_path(
    root: &Path,
    from_rel: &str,
    inc: &str,
    include_dirs: &[String],
) -> Result<(String, PathBuf)> {
    let from_dir = from_rel.rsplit_once('/').map(|(d, _)| d);
    let mut candidates: Vec<String> = Vec::new();
    if let Some(rel) = normalize_rel_components(from_dir, inc) {
        candidates.push(rel);
    }
    for dir in include_dirs {
        let norm_dir = dir.replace('\\', "/");
        if let Some(rel) = normalize_rel_components(Some(&norm_dir), inc)
            && !candidates.contains(&rel)
        {
            candidates.push(rel);
        }
    }
    if let Some(rel) = normalize_rel_components(None, inc)
        && !candidates.contains(&rel)
    {
        candidates.push(rel);
    }

    for cand in candidates {
        if let Ok(full) = check_no_reparse_point(root, &cand)
            && full.is_file()
        {
            return Ok((cand, full));
        }
    }

    Err(Diagnostic::new(
        "cblock.missing_header",
        format!("Included header \"{inc}\" from '{from_rel}' not found inside project"),
    ))
}

/// Scan the transitive `#include "..."` dependency closure across all `sources`,
/// `include_dirs`, and optional `generated_interface`, hashing every reachable file.
pub fn scan_transitive_includes(
    root: &Path,
    config: &CBlockBuildConfig,
    generated_interface: Option<&str>,
) -> Result<TransitiveHeaderClosure> {
    validate_cblock_build_config(root, config, generated_interface)?;

    let mut source_files = Vec::new();
    let mut header_map: BTreeMap<String, String> = BTreeMap::new();
    let mut queue: VecDeque<(String, String)> = VecDeque::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();

    for src in &config.sources {
        let norm = src.replace('\\', "/");
        let full = check_no_reparse_point(root, &norm)?;
        let bytes = fs::read(&full).map_err(|e| {
            Diagnostic::new("cblock.io_error", format!("Read '{norm}' failed: {e}"))
        })?;
        let digest = sha256(&bytes);
        source_files.push(HashedProjectFile {
            relative_path: norm.clone(),
            sha256: digest,
        });
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if visited.insert(norm.clone()) {
            queue.push_back((norm, text));
        }
    }

    let gen_hashed = if let Some(gi) = generated_interface {
        let norm = gi.replace('\\', "/");
        let full = check_no_reparse_point(root, &norm)?;
        let bytes = fs::read(&full).map_err(|e| {
            Diagnostic::new("cblock.io_error", format!("Read '{norm}' failed: {e}"))
        })?;
        let digest = sha256(&bytes);
        header_map.insert(norm.clone(), digest.clone());
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if visited.insert(norm.clone()) {
            queue.push_back((norm.clone(), text));
        }
        Some(HashedProjectFile {
            relative_path: norm,
            sha256: digest,
        })
    } else {
        None
    };

    while let Some((file_rel, text)) = queue.pop_front() {
        for directive in extract_include_directives(&text) {
            let resolved = match directive {
                IncludeDirective::Quoted(inc) => Some(resolve_include_path(
                    root,
                    &file_rel,
                    &inc,
                    &config.include_dirs,
                )?),
                IncludeDirective::Angle(inc) => {
                    // System headers like <stdint.h> live outside the project; only
                    // project-local <...> headers resolving inside includeDirs/root
                    // enter the verified transitive closure.
                    let mut cand_paths: Vec<String> = Vec::new();
                    for dir in &config.include_dirs {
                        let norm_dir = dir.replace('\\', "/");
                        if let Some(rel) = normalize_rel_components(Some(&norm_dir), &inc)
                            && !cand_paths.contains(&rel)
                        {
                            cand_paths.push(rel);
                        }
                    }
                    if let Some(rel) = normalize_rel_components(None, &inc)
                        && !cand_paths.contains(&rel)
                    {
                        cand_paths.push(rel);
                    }
                    cand_paths.into_iter().find_map(|cand| {
                        check_no_reparse_point(root, &cand)
                            .ok()
                            .filter(|full| full.is_file())
                            .map(|full| (cand, full))
                    })
                }
            };
            if let Some((resolved_rel, resolved_full)) = resolved
                && visited.insert(resolved_rel.clone())
            {
                let bytes = fs::read(&resolved_full).map_err(|e| {
                    Diagnostic::new(
                        "cblock.io_error",
                        format!("Read '{resolved_rel}' failed: {e}"),
                    )
                })?;
                let digest = sha256(&bytes);
                header_map.insert(resolved_rel.clone(), digest);
                let inc_text = String::from_utf8_lossy(&bytes).into_owned();
                queue.push_back((resolved_rel, inc_text));
            }
        }
    }

    let headers: Vec<HashedProjectFile> = header_map
        .into_iter()
        .map(|(relative_path, sha256)| HashedProjectFile {
            relative_path,
            sha256,
        })
        .collect();

    let mut digest_buf = String::new();
    for s in &source_files {
        digest_buf.push_str("S:");
        digest_buf.push_str(&s.relative_path);
        digest_buf.push(':');
        digest_buf.push_str(&s.sha256);
        digest_buf.push('\n');
    }
    for h in &headers {
        digest_buf.push_str("H:");
        digest_buf.push_str(&h.relative_path);
        digest_buf.push(':');
        digest_buf.push_str(&h.sha256);
        digest_buf.push('\n');
    }
    let closure_digest = sha256(digest_buf.as_bytes());

    Ok(TransitiveHeaderClosure {
        sources: source_files,
        headers,
        generated_interface: gen_hashed,
        closure_digest,
    })
}

#[derive(Debug, Clone)]
pub struct DetectedToolchain {
    pub kind: CBlockToolchain,
    pub compiler_path: PathBuf,
    pub is_msvc_target: bool,
    pub id: String,
}

fn find_in_path(exe_name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(exe_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn detect_clang_path() -> Option<PathBuf> {
    if let Ok(tc_dir) = env::var("DDEA_TOOLCHAIN_DIR") {
        let cand = Path::new(&tc_dir).join("bin/clang.exe");
        if cand.is_file() {
            return Some(cand);
        }
    }
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for rel in [
            "toolchain/llvm-mingw/bin/clang.exe",
            "toolchain/bin/clang.exe",
        ] {
            let cand = dir.join(rel);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    if let Some(p) = find_in_path("clang.exe") {
        return Some(p);
    }
    let llvm_default = PathBuf::from(r"C:\Program Files\LLVM\bin\clang.exe");
    if llvm_default.is_file() {
        return Some(llvm_default);
    }
    None
}

fn detect_clang_is_msvc_target(clang_path: &Path) -> bool {
    if let Ok(out) = Command::new(clang_path).arg("--version").output() {
        let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
        return text.contains("windows-msvc")
            || (!text.contains("windows-gnu") && !text.contains("mingw"));
    }
    true
}

/// 查验实际编译器二进制和目标架构。读取授权信息时不启动候选编译器。
pub fn cblock_compiler_digest(pref: CBlockToolchain) -> Result<String> {
    let path = match pref {
        CBlockToolchain::Auto => detect_clang_path().or_else(|| find_in_path("cl.exe")),
        CBlockToolchain::Clang => detect_clang_path(),
        CBlockToolchain::Msvc => find_in_path("cl.exe"),
    }
    .ok_or_else(|| Diagnostic::new("cblock.toolchain_missing", "未找到选定的本机 C 编译器。"))?;
    compiler_digest(&path)
}

fn compiler_digest(path: &Path) -> Result<String> {
    let path = fs::canonicalize(path)
        .map_err(|e| Diagnostic::new("cblock.toolchain_missing", format!("无法定位编译器。{e}")))?;
    let bytes = fs::read(&path)
        .map_err(|e| Diagnostic::new("cblock.toolchain_missing", format!("无法读取编译器。{e}")))?;
    let fingerprint = serde_json::json!({"path":path,"sha256":sha256(&bytes),"os":env::consts::OS,
        "arch":env::consts::ARCH,"abi":1,"pointerBits":usize::BITS});
    Ok(sha256(
        ddea_project::canonical_json(&fingerprint).as_bytes(),
    ))
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = path.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    path.to_path_buf()
}

pub fn detect_cblock_toolchain(pref: CBlockToolchain) -> Result<DetectedToolchain> {
    match pref {
        CBlockToolchain::Clang => {
            let p = detect_clang_path().ok_or_else(|| {
                Diagnostic::new(
                    "cblock.toolchain_missing",
                    "clang.exe was not found in bundled toolchain, PATH, or C:\\Program Files\\LLVM\\bin",
                )
            })?;
            let is_msvc_target = detect_clang_is_msvc_target(&p);
            Ok(DetectedToolchain {
                kind: CBlockToolchain::Clang,
                compiler_path: p,
                is_msvc_target,
                id: if is_msvc_target {
                    "clang-msvc".into()
                } else {
                    "clang-mingw".into()
                },
            })
        }
        CBlockToolchain::Msvc => {
            let p = find_in_path("cl.exe").ok_or_else(|| {
                Diagnostic::new(
                    "cblock.toolchain_missing",
                    "MSVC cl.exe was not found on PATH",
                )
            })?;
            Ok(DetectedToolchain {
                kind: CBlockToolchain::Msvc,
                compiler_path: p,
                is_msvc_target: true,
                id: "msvc-cl".into(),
            })
        }
        CBlockToolchain::Auto => {
            if let Some(p) = detect_clang_path() {
                let is_msvc_target = detect_clang_is_msvc_target(&p);
                Ok(DetectedToolchain {
                    kind: CBlockToolchain::Clang,
                    compiler_path: p,
                    is_msvc_target,
                    id: if is_msvc_target {
                        "clang-msvc".into()
                    } else {
                        "clang-mingw".into()
                    },
                })
            } else if let Some(p) = find_in_path("cl.exe") {
                Ok(DetectedToolchain {
                    kind: CBlockToolchain::Msvc,
                    compiler_path: p,
                    is_msvc_target: true,
                    id: "msvc-cl".into(),
                })
            } else {
                Err(Diagnostic::new(
                    "cblock.toolchain_missing",
                    "No C compiler found (tried bundled llvm-mingw, clang.exe, and cl.exe)",
                ))
            }
        }
    }
}

pub fn profile_compiler_flags(
    toolchain_kind: CBlockToolchain,
    is_msvc_target: bool,
    profile: CBlockBuildProfile,
) -> Vec<String> {
    match (toolchain_kind, profile) {
        (CBlockToolchain::Msvc, CBlockBuildProfile::Debug) => {
            vec!["/nologo".into(), "/Od".into(), "/Zi".into(), "/LD".into()]
        }
        (CBlockToolchain::Msvc, CBlockBuildProfile::Release) => {
            vec!["/nologo".into(), "/O2".into(), "/LD".into()]
        }
        (_, CBlockBuildProfile::Debug) => {
            if is_msvc_target {
                vec![
                    "-O0".into(),
                    "-g".into(),
                    "-gcodeview".into(),
                    "-shared".into(),
                    "-Wl,/debug".into(),
                ]
            } else {
                vec![
                    "-O0".into(),
                    "-g".into(),
                    "-gdwarf-4".into(),
                    "-shared".into(),
                ]
            }
        }
        (_, CBlockBuildProfile::Release) => vec!["-O2".into(), "-shared".into()],
    }
}

/// Compute deterministic `cacheKey` from validated config, transitive header closure,
/// compiler profile/flags, and architecture.
pub fn build_cblock_cache_key(
    root: &Path,
    config: &CBlockBuildConfig,
    generated_interface: Option<&str>,
    resolved_toolchain: &str,
    is_msvc_target: bool,
    arch: &str,
) -> Result<CBlockBuildPlan> {
    let closure = scan_transitive_includes(root, config, generated_interface)?;
    let tc_kind = match config.toolchain {
        CBlockToolchain::Msvc => CBlockToolchain::Msvc,
        _ if resolved_toolchain.starts_with("msvc") => CBlockToolchain::Msvc,
        _ => CBlockToolchain::Clang,
    };
    let flags = profile_compiler_flags(tc_kind, is_msvc_target, config.profile);

    let payload = serde_json::json!({
        "profile": "ddea.cblock-build.v1",
        "buildProfile": config.profile.as_str(),
        "toolchain": resolved_toolchain,
        "architecture": arch,
        "compilerFlags": flags,
        "closureDigest": closure.closure_digest,
        "includeDirs": config.include_dirs,
        "defines": config.defines,
        "extraOptions": config.extra_options,
    });
    let cache_key = sha256(ddea_project::canonical_json(&payload).as_bytes());

    Ok(CBlockBuildPlan {
        cache_key,
        closure,
        resolved_toolchain: resolved_toolchain.to_owned(),
        profile: config.profile,
        architecture: arch.to_owned(),
        compiler_flags: flags,
    })
}

fn inspect_abi_metadata(root: &Path, closure: &TransitiveHeaderClosure) -> CBlockAbiMetadata {
    let mut combined = String::new();
    for s in &closure.sources {
        if let Ok(text) = fs::read_to_string(root.join(&s.relative_path)) {
            combined.push_str(&text);
            combined.push('\n');
        }
    }
    for h in &closure.headers {
        if let Ok(text) = fs::read_to_string(root.join(&h.relative_path)) {
            combined.push_str(&text);
            combined.push('\n');
        }
    }
    CBlockAbiMetadata {
        has_ddea_init: combined.contains("ddea_init"),
        has_ddea_step: combined.contains("ddea_step"),
        has_ddea_terminate: combined.contains("ddea_terminate"),
        has_ddea_descriptor: combined.contains("ddea_descriptor"),
        expected_abi_version: 1,
    }
}

/// Compile a validated C-Block DLL into `out_dir` using the resolved toolchain
/// (`Debug` `-O0 -g` with `.pdb`/DWARF symbols or `Release` `-O2`), verifying
/// ABI metadata and producing deterministic cache keys.
pub fn compile_cblock_dll(
    root: &Path,
    config: &CBlockBuildConfig,
    generated_interface: Option<&str>,
    out_dir: &Path,
    artifact_stem: &str,
) -> Result<CBlockCompileResult> {
    let detected = detect_cblock_toolchain(config.toolchain)?;
    let compiler_digest = compiler_digest(&detected.compiler_path)?;
    let arch = std::env::consts::ARCH;
    let plan = build_cblock_cache_key(
        root,
        config,
        generated_interface,
        &format!("{}@{compiler_digest}", detected.id),
        detected.is_msvc_target,
        arch,
    )?;
    let abi_metadata = inspect_abi_metadata(root, &plan.closure);

    if !abi_metadata.has_ddea_step {
        return Err(Diagnostic::new(
            "cblock.missing_entry",
            "C-Block source must define required entry point 'ddea_step'",
        ));
    }

    fs::create_dir_all(out_dir)
        .map_err(|e| Diagnostic::new("cblock.io_error", format!("Create out_dir failed: {e}")))?;

    let safe_stem: String = artifact_stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let short_key = &plan.cache_key[..12];
    let base_name = format!("{safe_stem}_{}_{short_key}", config.profile.as_str());
    let clean_root = strip_verbatim_prefix(root);
    let clean_out_dir = strip_verbatim_prefix(out_dir);
    let dll_path = clean_out_dir.join(format!("{base_name}.dll"));
    let pdb_path = clean_out_dir.join(format!("{base_name}.pdb"));
    let def_path = clean_out_dir.join(format!("{base_name}.def"));

    let mut exports = vec!["ddea_step"];
    if abi_metadata.has_ddea_init {
        exports.push("ddea_init");
    }
    if abi_metadata.has_ddea_terminate {
        exports.push("ddea_terminate");
    }
    if abi_metadata.has_ddea_descriptor {
        exports.push("ddea_descriptor");
    }
    let def_content = format!("EXPORTS\n    {}\n", exports.join("\n    "));
    fs::write(&def_path, def_content)
        .map_err(|e| Diagnostic::new("cblock.io_error", format!("Write .def failed: {e}")))?;

    let mut cmd = Command::new(&detected.compiler_path);
    cmd.current_dir(&clean_root);

    for flag in &plan.compiler_flags {
        cmd.arg(flag);
    }
    for opt in &config.extra_options {
        cmd.arg(opt);
    }
    for inc in &config.include_dirs {
        let inc_path = clean_root.join(inc);
        if detected.kind == CBlockToolchain::Msvc {
            cmd.arg(format!("/I{}", inc_path.display()));
        } else {
            cmd.arg("-I").arg(inc_path);
        }
    }
    for def in &config.defines {
        if detected.kind == CBlockToolchain::Msvc {
            cmd.arg(format!("/D{def}"));
        } else {
            cmd.arg(format!("-D{def}"));
        }
    }
    for src in &plan.closure.sources {
        cmd.arg(clean_root.join(&src.relative_path));
    }

    if detected.kind == CBlockToolchain::Msvc {
        cmd.arg(format!("/Fe:{}", dll_path.display()));
        if config.profile == CBlockBuildProfile::Debug {
            cmd.arg(format!("/Fd:{}", pdb_path.display()));
        }
        cmd.arg("/link");
        cmd.arg(format!("/DEF:{}", def_path.display()));
        if config.profile == CBlockBuildProfile::Debug {
            cmd.arg("/DEBUG:FULL");
            cmd.arg(format!("/PDB:{}", pdb_path.display()));
        }
    } else {
        cmd.arg("-o").arg(&dll_path);
        if detected.is_msvc_target {
            cmd.arg(format!("-Wl,/DEF:{}", def_path.display()));
            if config.profile == CBlockBuildProfile::Debug {
                cmd.arg(format!("-Wl,/PDB:{}", pdb_path.display()));
            }
        } else {
            cmd.arg(&def_path);
        }
    }

    let output = cmd.output().map_err(|e| {
        Diagnostic::new(
            "cblock.compile_spawn_failed",
            format!(
                "Failed executing '{}': {e}",
                detected.compiler_path.display()
            ),
        )
    })?;

    let mut compiler_output = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        if !compiler_output.is_empty() {
            compiler_output.push('\n');
        }
        compiler_output.push_str(&stderr);
    }

    if !output.status.success() || !dll_path.is_file() {
        return Ok(CBlockCompileResult {
            ok: false,
            compiler_digest,
            profile: config.profile,
            toolchain: detected.id,
            cache_key: plan.cache_key,
            closure_digest: plan.closure.closure_digest,
            dll_path: None,
            dll_sha256: None,
            symbol_path: None,
            has_debug_symbols: false,
            abi_metadata: Some(abi_metadata),
            compiler_output: compiler_output.clone(),
            diagnostics: vec![Diagnostic::new(
                "cblock.compile_failed",
                format!("C-Block compilation failed:\n{compiler_output}"),
            )],
        });
    }

    let dll_bytes = fs::read(&dll_path).map_err(|e| {
        Diagnostic::new("cblock.io_error", format!("Read compiled DLL failed: {e}"))
    })?;
    let dll_sha256 = sha256(&dll_bytes);

    let (symbol_path, has_debug_symbols) = if config.profile == CBlockBuildProfile::Debug {
        if pdb_path.is_file() {
            (Some(pdb_path), true)
        } else if dll_bytes
            .windows(b".debug_info".len())
            .any(|w| w == b".debug_info")
        {
            (Some(dll_path.clone()), true)
        } else {
            (None, false)
        }
    } else {
        (None, false)
    };

    Ok(CBlockCompileResult {
        ok: true,
        compiler_digest,
        profile: config.profile,
        toolchain: detected.id,
        cache_key: plan.cache_key,
        closure_digest: plan.closure.closure_digest,
        dll_path: Some(dll_path),
        dll_sha256: Some(dll_sha256),
        symbol_path,
        has_debug_symbols,
        abi_metadata: Some(abi_metadata),
        compiler_output,
        diagnostics: Vec::new(),
    })
}
