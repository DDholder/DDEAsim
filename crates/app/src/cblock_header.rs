//! C-Block C99 header generator, parser, and port-table diff engine (A3c).
use crate::{Diagnostic, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

pub const SUPPORTED_CBLOCK_DTYPES: &[&str] = &["double", "float", "int32_t", "uint8_t", "bool"];

fn default_width() -> usize {
    1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CBlockField {
    pub id: String,
    pub dtype: String,
    #[serde(default = "default_width")]
    pub width: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CBlockSpec {
    pub block_name: String,
    pub params: Vec<CBlockField>,
    pub inputs: Vec<CBlockField>,
    pub outputs: Vec<CBlockField>,
    pub state: Vec<CBlockField>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CBlockDiffEntry {
    pub section: String,
    pub id: String,
    pub dtype: String,
    pub width: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CBlockTypeChange {
    pub section: String,
    pub id: String,
    pub old_dtype: String,
    pub new_dtype: String,
    pub old_width: usize,
    pub new_width: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CBlockWidthChange {
    pub section: String,
    pub id: String,
    pub dtype: String,
    pub old_width: usize,
    pub new_width: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CBlockHeaderDiff {
    pub parsed_spec: CBlockSpec,
    pub added: Vec<CBlockDiffEntry>,
    pub removed: Vec<CBlockDiffEntry>,
    pub type_changed: Vec<CBlockTypeChange>,
    pub width_changed: Vec<CBlockWidthChange>,
    pub unchanged: Vec<CBlockDiffEntry>,
}

fn is_valid_c_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    !matches!(
        s,
        "auto"
            | "break"
            | "case"
            | "char"
            | "const"
            | "continue"
            | "default"
            | "do"
            | "double"
            | "else"
            | "enum"
            | "extern"
            | "float"
            | "for"
            | "goto"
            | "if"
            | "inline"
            | "int"
            | "long"
            | "register"
            | "restrict"
            | "return"
            | "short"
            | "signed"
            | "sizeof"
            | "static"
            | "struct"
            | "switch"
            | "typedef"
            | "union"
            | "unsigned"
            | "void"
            | "volatile"
            | "while"
            | "_Bool"
            | "_Complex"
            | "_Imaginary"
    )
}

fn validate_fields(section: &str, fields: &[CBlockField]) -> Result<()> {
    let mut seen = HashSet::new();
    for (i, f) in fields.iter().enumerate() {
        let ptr = format!("/{section}/{i}");
        if !is_valid_c_ident(&f.id) || f.id == "_reserved" {
            return Err(Diagnostic::new(
                "cblock.invalid_id",
                format!("Invalid C identifier '{}' in {section}", f.id),
            )
            .at(format!("{ptr}/id")));
        }
        if !seen.insert(f.id.as_str()) {
            return Err(Diagnostic::new(
                "cblock.duplicate_field",
                format!("Duplicate field '{}' in {section}", f.id),
            )
            .at(format!("{ptr}/id")));
        }
        if !SUPPORTED_CBLOCK_DTYPES.contains(&f.dtype.as_str()) {
            return Err(Diagnostic::new(
                "cblock.unsupported_type",
                format!(
                    "Unsupported dtype '{}' in {section}; expected one of {}",
                    f.dtype,
                    SUPPORTED_CBLOCK_DTYPES.join(", ")
                ),
            )
            .at(format!("{ptr}/dtype")));
        }
        if f.width == 0 {
            return Err(Diagnostic::new(
                "cblock.invalid_width",
                format!("Width for '{}' in {section} must be >= 1", f.id),
            )
            .at(format!("{ptr}/width")));
        }
    }
    Ok(())
}

fn emit_struct(out: &mut String, struct_name: &str, fields: &[CBlockField]) {
    out.push_str("typedef struct {\n");
    if fields.is_empty() {
        out.push_str("    uint8_t _reserved;\n");
    } else {
        for f in fields {
            let dtype = if f.dtype == "bool" {
                "DDEA_BOOL"
            } else {
                &f.dtype
            };
            if f.width == 1 {
                out.push_str(&format!("    {} {};\n", dtype, f.id));
            } else {
                out.push_str(&format!("    {} {}[{}];\n", dtype, f.id, f.width));
            }
        }
    }
    out.push_str(&format!("}} {struct_name};\n\n"));
}

/// Generate a deterministic C99 header from a C-Block specification.
pub fn generate_cblock_header(spec: &CBlockSpec) -> Result<String> {
    if !is_valid_c_ident(&spec.block_name) {
        return Err(Diagnostic::new(
            "cblock.invalid_name",
            format!("Invalid C-Block name '{}'", spec.block_name),
        )
        .at("/blockName"));
    }
    validate_fields("params", &spec.params)?;
    validate_fields("inputs", &spec.inputs)?;
    validate_fields("outputs", &spec.outputs)?;
    validate_fields("state", &spec.state)?;

    let guard = format!("DDEA_CBLOCK_{}_H", spec.block_name.to_ascii_uppercase());
    let mut out = String::new();
    out.push_str(&format!("#ifndef {guard}\n#define {guard}\n\n"));
    out.push_str("#include <stdint.h>\n\n");
    if [&spec.params, &spec.inputs, &spec.outputs, &spec.state]
        .into_iter()
        .flatten()
        .any(|f| f.dtype == "bool")
    {
        out.push_str("#define DDEA_BOOL uint8_t\n");
    }
    emit_struct(&mut out, "BlockParams", &spec.params);
    emit_struct(&mut out, "BlockInputs", &spec.inputs);
    emit_struct(&mut out, "BlockOutputs", &spec.outputs);
    emit_struct(&mut out, "BlockState", &spec.state);
    out.push_str("void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y);\n");
    out.push_str("void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y,\n");
    out.push_str("               BlockState *s, const BlockParams *p);\n");
    out.push_str("void ddea_terminate(BlockState *s, const BlockParams *p);\n\n");
    out.push_str(&format!("#endif /* {guard} */\n"));
    Ok(out)
}

fn line_err(code: &str, line: usize, msg: impl Into<String>) -> Diagnostic {
    let mut d = Diagnostic::new(code, msg);
    d.line = line.max(1);
    d
}

/// Replace comments and preprocessor directives with spaces while preserving `\n` so
/// 1-based line numbers remain accurate for every character offset.
fn preprocess_preserving_lines(text: &str) -> std::result::Result<String, Diagnostic> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut line = 1usize;
    let mut at_line_start = true;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' {
            out.push('\n');
            line += 1;
            at_line_start = true;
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
            let start_line = line;
            out.push_str("  ");
            i += 2;
            let mut closed = false;
            while i < bytes.len() {
                if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    out.push_str("  ");
                    i += 2;
                    closed = true;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                    line += 1;
                } else {
                    out.push(' ');
                }
                i += 1;
            }
            if !closed {
                return Err(line_err(
                    "cblock.syntax_error",
                    start_line,
                    "Unterminated block comment",
                ));
            }
            continue;
        }
        if at_line_start && b == b'#' {
            while i < bytes.len() {
                if bytes[i] == b'\\' && bytes.get(i + 1) == Some(&b'\n') {
                    out.push_str(" \n");
                    line += 1;
                    i += 2;
                } else if bytes[i] == b'\\'
                    && bytes.get(i + 1) == Some(&b'\r')
                    && bytes.get(i + 2) == Some(&b'\n')
                {
                    out.push_str("  \n");
                    line += 1;
                    i += 3;
                } else if bytes[i] == b'\n' {
                    break;
                } else {
                    out.push(' ');
                    i += 1;
                }
            }
            continue;
        }
        if !b.is_ascii_whitespace() {
            at_line_start = false;
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    Ok(out)
}

fn line_at(text: &str, byte_offset: usize) -> usize {
    1 + text[..byte_offset.min(text.len())]
        .bytes()
        .filter(|&b| b == b'\n')
        .count()
}

fn parse_struct_fields(
    body: &str,
    body_start_offset: usize,
    full_clean: &str,
    struct_name: &str,
) -> Result<Vec<CBlockField>> {
    let mut fields = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor = 0usize;

    while cursor < body.len() {
        let rest = &body[cursor..];
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            break;
        }
        let stmt_rel = rest.len() - trimmed.len();
        let stmt_start = cursor + stmt_rel;
        let stmt_line = line_at(full_clean, body_start_offset + stmt_start);

        let Some(semi_rel) = body[stmt_start..].find(';') else {
            return Err(line_err(
                "cblock.syntax_error",
                stmt_line,
                format!("Missing ';' in {struct_name} declaration"),
            ));
        };
        let stmt = body[stmt_start..stmt_start + semi_rel].trim();
        cursor = stmt_start + semi_rel + 1;

        if stmt.is_empty() {
            return Err(line_err(
                "cblock.syntax_error",
                stmt_line,
                format!("Empty declaration ';' in {struct_name}"),
            ));
        }
        if stmt.contains('*') {
            return Err(line_err(
                "cblock.unsupported_type",
                stmt_line,
                format!("Pointer fields are unsupported in {struct_name}: '{stmt}'"),
            ));
        }

        let mut parts = stmt.splitn(2, char::is_whitespace);
        let dtype = parts.next().unwrap_or_default().trim();
        let dtype = if dtype == "DDEA_BOOL" { "bool" } else { dtype };
        let declarators = parts.next().unwrap_or_default().trim();

        if !SUPPORTED_CBLOCK_DTYPES.contains(&dtype) {
            return Err(line_err(
                "cblock.unsupported_type",
                stmt_line,
                format!(
                    "Unsupported field type '{dtype}' in {struct_name}; supported types: {}",
                    SUPPORTED_CBLOCK_DTYPES.join(", ")
                ),
            ));
        }
        if declarators.is_empty() {
            return Err(line_err(
                "cblock.syntax_error",
                stmt_line,
                format!("Missing field identifier in {struct_name}"),
            ));
        }

        for decl in declarators.split(',') {
            let decl = decl.trim();
            if decl.is_empty() {
                return Err(line_err(
                    "cblock.syntax_error",
                    stmt_line,
                    format!("Trailing or empty declarator in {struct_name}"),
                ));
            }
            let (id, width) = if let Some((name_part, rest_arr)) = decl.split_once('[') {
                let Some(inner) = rest_arr.strip_suffix(']') else {
                    return Err(line_err(
                        "cblock.syntax_error",
                        stmt_line,
                        format!("Malformed array declarator '{decl}' in {struct_name}"),
                    ));
                };
                if inner.contains('[') || inner.contains(']') {
                    return Err(line_err(
                        "cblock.unsupported_type",
                        stmt_line,
                        format!("Multi-dimensional arrays are unsupported: '{decl}'"),
                    ));
                }
                let width: usize = inner.trim().parse().map_err(|_| {
                    line_err(
                        "cblock.invalid_width",
                        stmt_line,
                        format!("Expected positive integer array width in '{decl}'"),
                    )
                })?;
                if width == 0 {
                    return Err(line_err(
                        "cblock.invalid_width",
                        stmt_line,
                        format!("Array width must be >= 1 in '{decl}'"),
                    ));
                }
                (name_part.trim(), width)
            } else {
                if decl.contains(']') || decl.contains(' ') || decl.contains('\t') {
                    return Err(line_err(
                        "cblock.syntax_error",
                        stmt_line,
                        format!("Invalid field declarator '{decl}' in {struct_name}"),
                    ));
                }
                (decl, 1)
            };

            if id == "_reserved" {
                continue;
            }
            if !is_valid_c_ident(id) {
                return Err(line_err(
                    "cblock.invalid_id",
                    stmt_line,
                    format!("Invalid C identifier '{id}' in {struct_name}"),
                ));
            }
            if !seen.insert(id.to_owned()) {
                return Err(line_err(
                    "cblock.duplicate_field",
                    stmt_line,
                    format!("Duplicate field '{id}' in {struct_name}"),
                ));
            }
            fields.push(CBlockField {
                id: id.to_owned(),
                dtype: dtype.to_owned(),
                width,
            });
        }
    }

    Ok(fields)
}

pub fn parse_cblock_header(header_text: &str, block_name: &str) -> Result<CBlockSpec> {
    let clean = preprocess_preserving_lines(header_text)?;
    let mut spec = CBlockSpec {
        block_name: block_name.to_owned(),
        ..Default::default()
    };

    let mut seen_structs = HashSet::new();
    let mut pos = 0usize;

    while pos < clean.len() {
        let rest = &clean[pos..];
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            break;
        }
        let stmt_start = pos + (rest.len() - trimmed.len());
        let stmt_line = line_at(&clean, stmt_start);

        if trimmed.starts_with("typedef")
            && trimmed
                .as_bytes()
                .get("typedef".len())
                .is_some_and(|b| b.is_ascii_whitespace())
        {
            let after_typedef = trimmed["typedef".len()..].trim_start();
            if !after_typedef.starts_with("struct") {
                return Err(line_err(
                    "cblock.syntax_error",
                    stmt_line,
                    "Only typedef struct { ... } declarations are supported",
                ));
            }
            let Some(open_rel) = clean[stmt_start..].find('{') else {
                return Err(line_err(
                    "cblock.syntax_error",
                    stmt_line,
                    "Expected '{' in typedef struct",
                ));
            };
            let open_abs = stmt_start + open_rel;
            let header_prefix = clean[stmt_start + "typedef".len()..open_abs].trim();
            // Must be "struct" or "struct <TagName>"
            let prefix_tokens: Vec<&str> = header_prefix.split_whitespace().collect();
            if !(prefix_tokens.len() == 1 && prefix_tokens[0] == "struct"
                || prefix_tokens.len() == 2
                    && prefix_tokens[0] == "struct"
                    && is_valid_c_ident(prefix_tokens[1]))
            {
                return Err(line_err(
                    "cblock.syntax_error",
                    stmt_line,
                    format!("Malformed typedef struct header at line {stmt_line}"),
                ));
            }

            let Some(close_rel) = clean[open_abs + 1..].find('}') else {
                return Err(line_err(
                    "cblock.syntax_error",
                    stmt_line,
                    "Unterminated typedef struct body (missing '}')",
                ));
            };
            let close_abs = open_abs + 1 + close_rel;
            let body = &clean[open_abs + 1..close_abs];
            if body.contains('{') {
                return Err(line_err(
                    "cblock.syntax_error",
                    stmt_line,
                    "Nested structs are not supported",
                ));
            }

            let Some(semi_rel) = clean[close_abs + 1..].find(';') else {
                return Err(line_err(
                    "cblock.syntax_error",
                    line_at(&clean, close_abs),
                    "Missing ';' after struct typedef name",
                ));
            };
            let struct_name = clean[close_abs + 1..close_abs + 1 + semi_rel].trim();
            if !matches!(
                struct_name,
                "BlockParams" | "BlockInputs" | "BlockOutputs" | "BlockState"
            ) {
                return Err(line_err(
                    "cblock.unknown_struct",
                    line_at(&clean, close_abs + 1),
                    format!(
                        "Unsupported struct '{struct_name}'; expected BlockParams, BlockInputs, BlockOutputs, or BlockState"
                    ),
                ));
            }
            if !seen_structs.insert(struct_name.to_owned()) {
                return Err(line_err(
                    "cblock.duplicate_struct",
                    line_at(&clean, close_abs + 1),
                    format!("Duplicate definition of {struct_name}"),
                ));
            }

            let fields = parse_struct_fields(body, open_abs + 1, &clean, struct_name)?;
            match struct_name {
                "BlockParams" => spec.params = fields,
                "BlockInputs" => spec.inputs = fields,
                "BlockOutputs" => spec.outputs = fields,
                "BlockState" => spec.state = fields,
                _ => unreachable!(),
            }
            pos = close_abs + 1 + semi_rel + 1;
        } else if trimmed.starts_with("void")
            && trimmed
                .as_bytes()
                .get("void".len())
                .is_some_and(|b| b.is_ascii_whitespace())
        {
            let Some(semi_rel) = clean[stmt_start..].find(';') else {
                return Err(line_err(
                    "cblock.syntax_error",
                    stmt_line,
                    "Missing ';' in function prototype",
                ));
            };
            let proto = clean[stmt_start..stmt_start + semi_rel].trim();
            let valid_proto = proto.contains("ddea_init(")
                || proto.contains("ddea_step(")
                || proto.contains("ddea_terminate(");
            if !valid_proto || !proto.ends_with(')') {
                return Err(line_err(
                    "cblock.syntax_error",
                    stmt_line,
                    format!("Unsupported function declaration: '{proto}'"),
                ));
            }
            pos = stmt_start + semi_rel + 1;
        } else {
            return Err(line_err(
                "cblock.syntax_error",
                stmt_line,
                format!("Unexpected declaration at line {stmt_line}"),
            ));
        }
    }

    if seen_structs.is_empty() {
        return Err(line_err(
            "cblock.empty_header",
            1,
            "Header contains no BlockParams/BlockInputs/BlockOutputs/BlockState structs",
        ));
    }

    Ok(spec)
}

fn diff_section(
    section: &str,
    current: &[CBlockField],
    parsed: &[CBlockField],
    diff: &mut CBlockHeaderDiff,
) {
    let cur_map: BTreeMap<&str, &CBlockField> =
        current.iter().map(|f| (f.id.as_str(), f)).collect();
    let new_map: BTreeMap<&str, &CBlockField> = parsed.iter().map(|f| (f.id.as_str(), f)).collect();

    for f in parsed {
        match cur_map.get(f.id.as_str()) {
            None => diff.added.push(CBlockDiffEntry {
                section: section.to_owned(),
                id: f.id.clone(),
                dtype: f.dtype.clone(),
                width: f.width,
            }),
            Some(old) => {
                if old.dtype == f.dtype && old.width == f.width {
                    diff.unchanged.push(CBlockDiffEntry {
                        section: section.to_owned(),
                        id: f.id.clone(),
                        dtype: f.dtype.clone(),
                        width: f.width,
                    });
                } else {
                    if old.dtype != f.dtype {
                        diff.type_changed.push(CBlockTypeChange {
                            section: section.to_owned(),
                            id: f.id.clone(),
                            old_dtype: old.dtype.clone(),
                            new_dtype: f.dtype.clone(),
                            old_width: old.width,
                            new_width: f.width,
                        });
                    }
                    if old.width != f.width {
                        diff.width_changed.push(CBlockWidthChange {
                            section: section.to_owned(),
                            id: f.id.clone(),
                            dtype: f.dtype.clone(),
                            old_width: old.width,
                            new_width: f.width,
                        });
                    }
                }
            }
        }
    }

    for f in current {
        if !new_map.contains_key(f.id.as_str()) {
            diff.removed.push(CBlockDiffEntry {
                section: section.to_owned(),
                id: f.id.clone(),
                dtype: f.dtype.clone(),
                width: f.width,
            });
        }
    }
}

/// Parse an external C-Block header and compute a structured diff against `current`.
pub fn parse_and_diff_cblock_header(
    current: &CBlockSpec,
    header_text: &str,
) -> Result<CBlockHeaderDiff> {
    let parsed = parse_cblock_header(header_text, &current.block_name)?;
    let mut diff = CBlockHeaderDiff {
        parsed_spec: parsed.clone(),
        ..Default::default()
    };
    diff_section("params", &current.params, &parsed.params, &mut diff);
    diff_section("inputs", &current.inputs, &parsed.inputs, &mut diff);
    diff_section("outputs", &current.outputs, &parsed.outputs, &mut diff);
    diff_section("state", &current.state, &parsed.state, &mut diff);
    Ok(diff)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> CBlockSpec {
        CBlockSpec {
            block_name: "pi_ctrl".into(),
            params: vec![
                CBlockField {
                    id: "kp".into(),
                    dtype: "float".into(),
                    width: 1,
                },
                CBlockField {
                    id: "ki".into(),
                    dtype: "float".into(),
                    width: 1,
                },
            ],
            inputs: vec![
                CBlockField {
                    id: "vout".into(),
                    dtype: "double".into(),
                    width: 1,
                },
                CBlockField {
                    id: "iabc".into(),
                    dtype: "float".into(),
                    width: 3,
                },
            ],
            outputs: vec![CBlockField {
                id: "duty".into(),
                dtype: "double".into(),
                width: 1,
            }],
            state: vec![CBlockField {
                id: "integral".into(),
                dtype: "double".into(),
                width: 1,
            }],
        }
    }

    #[test]
    fn generates_c99_header_and_roundtrips_unchanged() {
        let spec = sample_spec();
        let header = generate_cblock_header(&spec).unwrap();
        assert!(header.contains("#include <stdint.h>"));
        assert!(header.contains("float iabc[3];"));
        assert!(header.contains("void ddea_init("));
        assert!(header.contains("void ddea_step("));
        assert!(header.contains("void ddea_terminate("));

        let diff = parse_and_diff_cblock_header(&spec, &header).unwrap();
        assert!(diff.added.is_empty());
        assert!(diff.removed.is_empty());
        assert!(diff.type_changed.is_empty());
        assert!(diff.width_changed.is_empty());
        assert_eq!(diff.unchanged.len(), 6);
        assert_eq!(diff.parsed_spec, spec);
    }

    #[test]
    fn parses_comma_separated_and_diffs_added_removed_type_width() {
        let cur = sample_spec();
        let updated = r#"
#include <stdint.h>
typedef struct { double kp; } BlockParams;
typedef struct { double vout; float iabc[4]; uint8_t fault; } BlockInputs;
typedef struct { double duty; } BlockOutputs;
typedef struct { double integral; } BlockState;
"#;
        let diff = parse_and_diff_cblock_header(&cur, updated).unwrap();
        assert_eq!(diff.added.len(), 1);
        assert_eq!(diff.added[0].id, "fault");
        assert_eq!(diff.removed.len(), 1);
        assert_eq!(diff.removed[0].id, "ki");
        assert_eq!(diff.type_changed.len(), 1);
        assert_eq!(diff.type_changed[0].id, "kp");
        assert_eq!(diff.type_changed[0].old_dtype, "float");
        assert_eq!(diff.type_changed[0].new_dtype, "double");
        assert_eq!(diff.width_changed.len(), 1);
        assert_eq!(diff.width_changed[0].id, "iabc");
        assert_eq!(diff.width_changed[0].old_width, 3);
        assert_eq!(diff.width_changed[0].new_width, 4);
    }

    #[test]
    fn invalid_declarations_report_exact_line_numbers() {
        let cur = sample_spec();
        let bad = "#include <stdint.h>\ntypedef struct {\n    int64_t bad;\n} BlockInputs;\n";
        let err = parse_and_diff_cblock_header(&cur, bad).unwrap_err();
        assert_eq!(err.code, "cblock.unsupported_type");
        assert_eq!(err.line, 3);

        let bad_width = "typedef struct {\n  double x[0];\n} BlockOutputs;\n";
        let err2 = parse_and_diff_cblock_header(&cur, bad_width).unwrap_err();
        assert_eq!(err2.code, "cblock.invalid_width");
        assert_eq!(err2.line, 2);
    }
}
