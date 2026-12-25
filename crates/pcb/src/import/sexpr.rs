//! 限制文件、嵌套与节点数。普通原子借用原始字节，不展开任何外部引用。
use super::{Diagnostic, Result, error};
use std::borrow::Cow;

#[derive(Debug)]
pub(super) enum Expr<'a> {
    Atom(Cow<'a, str>),
    List(Vec<Expr<'a>>),
}

impl Expr<'_> {
    pub fn items(&self) -> &[Self] {
        match self {
            Self::List(v) => v,
            _ => &[],
        }
    }
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Atom(s) => Some(s),
            _ => None,
        }
    }
    pub fn arg(&self, index: usize) -> Option<&str> {
        self.items().get(index).and_then(Self::text)
    }
    pub fn need(&self, index: usize) -> Result<&str> {
        self.arg(index).ok_or_else(|| self.invalid("参数缺失"))
    }
    pub fn tag(&self) -> &str {
        self.arg(0).unwrap_or_default()
    }
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Self> + 'a {
        self.items().iter().filter(move |x| x.tag() == name)
    }
    pub fn child(&self, name: &str) -> Option<&Self> {
        self.items().iter().find(|x| x.tag() == name)
    }
    pub fn field(&self, name: &str) -> Result<&Self> {
        self.child(name)
            .ok_or_else(|| self.invalid(&format!("缺少 {name} 字段")))
    }
    pub fn value(&self, name: &str) -> Option<&str> {
        self.child(name)?.arg(1)
    }
    pub fn invalid(&self, detail: &str) -> Diagnostic {
        let issue = error(
            "pcb.invalid_field",
            format!("{} 对象的{detail}", self.tag()),
        );
        if let Some(id) = self.value("uuid") {
            issue.at(id)
        } else {
            issue
        }
    }
    pub fn number(&self, index: usize) -> Result<f64> {
        self.need(index)?
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite() && n.abs() <= 1_000_000.)
            .ok_or_else(|| self.invalid("数值非有限或超出范围"))
    }
    pub fn size(&self, index: usize) -> Result<f64> {
        let m = self.number(index)? * 1e-3;
        if m <= 0. {
            return Err(self.invalid("长度、孔径或宽度必须大于零"));
        }
        Ok(m)
    }
    pub fn point(&self) -> Result<[f64; 2]> {
        Ok([self.number(1)? * 1e-3, self.number(2)? * 1e-3])
    }
    pub fn angle(&self) -> Result<f64> {
        // KiCad 的 y 轴朝下，正角为视觉逆时针。
        Ok(if self.arg(3).is_some() {
            -self.number(3)?.to_radians()
        } else {
            0.
        })
    }
}

pub(super) fn parse(bytes: &[u8]) -> Result<Expr<'_>> {
    if bytes.len() > 64 * 1024 * 1024 {
        return Err(error("pcb.import_limit", "版图超过 64 MiB 的导入限制"));
    }
    let source = std::str::from_utf8(bytes)
        .map_err(|_| error("pcb.invalid_encoding", "版图应为 UTF-8 文本"))?
        .trim_start_matches('\u{feff}');
    let mut parser = Parser {
        source,
        at: 0,
        remaining: 2_000_000,
    };
    let root = parser.read(0)?;
    if parser.peek().is_some() || root.tag() != "kicad_pcb" {
        return Err(parser.syntax("需要且只允许一个 kicad_pcb 根节点"));
    }
    Ok(root)
}

struct Parser<'a> {
    source: &'a str,
    at: usize,
    remaining: usize,
}

impl<'a> Parser<'a> {
    fn syntax(&self, message: &str) -> Diagnostic {
        error(
            "pcb.invalid_syntax",
            format!("版图第 {} 字节附近{message}", self.at + 1),
        )
    }
    fn peek(&mut self) -> Option<u8> {
        let bytes = self.source.as_bytes();
        while bytes.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
        bytes.get(self.at).copied()
    }
    fn read(&mut self, depth: usize) -> Result<Expr<'a>> {
        if depth >= 64 || self.remaining == 0 {
            return Err(error("pcb.import_limit", "S 表达式嵌套过深或节点过多"));
        }
        self.remaining -= 1;
        let bytes = self.source.as_bytes();
        match self.peek() {
            Some(b'(') => {
                self.at += 1;
                let mut children = Vec::new();
                loop {
                    match self.peek() {
                        Some(b')') => {
                            self.at += 1;
                            return Ok(Expr::List(children));
                        }
                        None => return Err(self.syntax("缺少右括号，文件可能被截断")),
                        _ => children.push(self.read(depth + 1)?),
                    }
                }
            }
            Some(b'"') => {
                self.at += 1;
                let mut start = self.at;
                let mut decoded: Option<String> = None;
                while let Some(&c) = bytes.get(self.at) {
                    match c {
                        b'"' => {
                            let tail = &self.source[start..self.at];
                            self.at += 1;
                            return Ok(Expr::Atom(match decoded {
                                None => Cow::Borrowed(tail),
                                Some(mut s) => {
                                    s.push_str(tail);
                                    Cow::Owned(s)
                                }
                            }));
                        }
                        b'\\' => {
                            let buf = decoded.get_or_insert_with(String::new);
                            buf.push_str(&self.source[start..self.at]);
                            self.at += 1;
                            let ch = self.source[self.at..]
                                .chars()
                                .next()
                                .ok_or_else(|| self.syntax("转义符后缺少字符"))?;
                            match ch {
                                'n' => buf.push('\n'),
                                'r' => buf.push('\r'),
                                't' => buf.push('\t'),
                                '"' | '\\' => buf.push(ch),
                                _ => {
                                    buf.push('\\');
                                    buf.push(ch);
                                }
                            }
                            self.at += ch.len_utf8();
                            start = self.at;
                        }
                        0 => return Err(self.syntax("存在非法空字符")),
                        _ => self.at += 1,
                    }
                }
                Err(self.syntax("字符串未闭合"))
            }
            Some(b')') | None => Err(self.syntax("未找到合法表达式")),
            _ => {
                let start = self.at;
                while let Some(&c) = bytes.get(self.at) {
                    if c.is_ascii_whitespace() || matches!(c, b'(' | b')') {
                        break;
                    }
                    if matches!(c, 0 | b'"') {
                        return Err(self.syntax("原子中包含非法字符"));
                    }
                    self.at += 1;
                }
                Ok(Expr::Atom(Cow::Borrowed(&self.source[start..self.at])))
            }
        }
    }
}
