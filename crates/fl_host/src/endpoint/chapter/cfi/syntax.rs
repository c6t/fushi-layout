//! EPUB CFI 1.1 §2.2、§2.3 和 §3.4。包路径由书脊先解析，此处只接收内容文档中的局部路径。
//! 按分隔符逐个消费，断言里的转义逗号、分号和方括号不能参与路径或范围切分。
use crate::Error;

type Result<T> = std::result::Result<T, Error>;
const INVALID: Error = Error::InvalidRange;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Bias {
    #[default]
    Auto,
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Step {
    pub index: usize,
    pub id: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub(super) struct Assertion {
    pub before: String,
    pub after: String,
    bias: Bias,
}

#[derive(Debug, Clone)]
pub(super) enum Offset {
    Text(usize, Assertion),
    Media {
        seconds: Option<f64>,
        percent: Option<[f64; 2]>,
    },
}

#[derive(Debug, Default, Clone)]
pub(super) struct Path {
    /// 每个 ! 前的局部路径。断言内的 ! 保留在值里，范围两端独立拼接。
    pub via: Vec<Vec<Step>>,
    pub steps: Vec<Step>,
    pub offset: Option<Offset>,
    pub bias: Bias,
}

pub(super) struct Reference {
    pub start: Path,
    pub end: Option<Path>,
}

struct Parser<'a>(&'a str);

impl Parser<'_> {
    fn eat(&mut self, token: char) -> bool {
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            return true;
        }
        false
    }

    fn digits(&mut self) -> Result<&str> {
        let len = self.0.bytes().take_while(u8::is_ascii_digit).count();
        if len == 0 {
            return Err(INVALID);
        }
        let (digits, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(digits)
    }

    fn whole(&mut self) -> Result<&str> {
        let digits = self.digits()?;
        if digits.len() > 1 && digits.starts_with('0') {
            return Err(INVALID);
        }
        Ok(digits)
    }

    fn integer(&mut self) -> Result<usize> {
        self.whole()?.parse().map_err(|_| INVALID)
    }

    fn number(&mut self, percent: bool) -> Result<f64> {
        let start = self.0;
        let integer = self.whole()?;
        let hundred = percent && integer == "100";
        if percent && (integer.len() > 3 || (integer.len() == 3 && !hundred)) {
            return Err(INVALID);
        }
        // 先按十进制检查 100 的边界，不能靠 f64 舍入把越界小数放进来。
        if self.eat('.') && (hundred || self.digits()?.ends_with('0')) {
            return Err(INVALID);
        }
        let value: f64 = start[..start.len() - self.0.len()]
            .parse()
            .map_err(|_| INVALID)?;
        value.is_finite().then_some(value).ok_or(INVALID)
    }

    fn value(&mut self) -> Result<String> {
        const SPECIAL: &str = "^[](),;=";
        let mut out = String::new();
        while let Some(c) = self.0.chars().next() {
            if self.eat('^') {
                let escaped = self.0.chars().next().ok_or(INVALID)?;
                if !SPECIAL.contains(escaped) {
                    return Err(INVALID);
                }
                out.push(escaped);
                self.0 = &self.0[escaped.len_utf8()..];
            } else if SPECIAL.contains(c) {
                break;
            } else {
                if (c < ' ' && !matches!(c, '\n' | '\t' | '\r'))
                    || matches!(c, '\u{fffe}' | '\u{ffff}')
                {
                    return Err(INVALID);
                }
                out.push(c);
                self.0 = &self.0[c.len_utf8()..];
            }
        }
        Ok(out)
    }

    fn parameter(&mut self, a: &mut Assertion) -> Result<()> {
        let key = self.value()?;
        if key.is_empty() || key.contains(' ') || !self.eat('=') {
            return Err(INVALID);
        }
        let first = self.value()?;
        if first.is_empty() {
            return Err(INVALID);
        }
        if key == "s" {
            if a.bias != Bias::Auto || self.0.starts_with(',') {
                return Err(INVALID);
            }
            a.bias = match first.as_str() {
                "a" => Bias::After,
                "b" => Bias::Before,
                _ => return Err(INVALID),
            };
        }
        // §4 的扩展参数可以有多个值，未知参数不影响定位。
        while self.eat(',') {
            if self.value()?.is_empty() {
                return Err(INVALID);
            }
        }
        Ok(())
    }

    fn assertion(&mut self) -> Result<Assertion> {
        if !self.eat('[') {
            return Ok(Assertion::default());
        }
        let mut a = Assertion {
            before: self.value()?,
            ..Default::default()
        };
        if self.eat(',') {
            a.after = self.value()?;
            if a.after.is_empty() {
                return Err(INVALID);
            }
        } else if a.before.is_empty() && !self.0.starts_with(';') {
            return Err(INVALID);
        }
        while self.eat(';') {
            self.parameter(&mut a)?;
        }
        self.eat(']').then_some(a).ok_or(INVALID)
    }

    fn media(&mut self, path: &mut Path) -> Result<()> {
        let seconds = self.eat('~').then(|| self.number(false)).transpose()?;
        let percent = if self.eat('@') {
            let x = self.number(true)?;
            if !self.eat(':') {
                return Err(INVALID);
            }
            let y = self.number(true)?;
            Some([x, y])
        } else {
            None
        };
        let a = self.assertion()?;
        if !a.before.is_empty()
            || !a.after.is_empty()
            || (percent.is_some() && a.bias != Bias::Auto)
        {
            return Err(INVALID);
        }
        path.offset = Some(Offset::Media { seconds, percent });
        path.bias = a.bias;
        Ok(())
    }

    fn local_steps(&mut self, path: &mut Path) -> Result<()> {
        while self.eat('/') {
            if path.bias != Bias::Auto {
                return Err(INVALID);
            }
            let index = self.integer()?;
            let a = self.assertion()?;
            let id = (!a.before.is_empty()).then_some(a.before);
            if !a.after.is_empty() || (index % 2 == 1 && id.is_some()) {
                return Err(INVALID);
            }
            path.steps.push(Step { index, id });
            path.bias = a.bias;
        }
        if path.steps.is_empty() {
            return Err(INVALID);
        }
        Ok(())
    }

    fn extend(&mut self, mut path: Path) -> Result<Path> {
        self.local_steps(&mut path)?;
        while self.eat('!') {
            if path.bias != Bias::Auto
                || path
                    .steps
                    .last()
                    .is_none_or(|step| step.index == 0 || step.index % 2 != 0)
                || !self.0.starts_with('/')
            {
                return Err(INVALID);
            }
            path.via.push(std::mem::take(&mut path.steps));
            self.local_steps(&mut path)?;
        }
        if self.0.starts_with([':', '~', '@']) && path.bias != Bias::Auto {
            return Err(INVALID);
        }
        if self.eat(':') {
            let offset = self.integer()?;
            let a = self.assertion()?;
            path.bias = a.bias;
            path.offset = Some(Offset::Text(offset, a));
        } else if self.0.starts_with(['~', '@']) {
            self.media(&mut path)?;
        }
        Ok(path)
    }

    fn range(&mut self, parent: Path) -> Result<Reference> {
        if parent.offset.is_some() || parent.bias != Bias::Auto {
            return Err(INVALID);
        }
        let mut start = self.extend(parent.clone())?;
        if !self.eat(',') || self.0.is_empty() {
            return Err(INVALID);
        }
        let mut end = self.extend(parent)?;
        if start.bias != Bias::Auto || end.bias != Bias::Auto {
            return Err(INVALID);
        }
        start.bias = Bias::After;
        end.bias = Bias::Before;
        Ok(Reference {
            start,
            end: Some(end),
        })
    }
}

pub(super) fn parse(fragment: &str) -> Result<Reference> {
    let inner = fragment
        .strip_prefix("epubcfi(")
        .and_then(|v| v.strip_suffix(')'))
        .ok_or(INVALID)?;
    let mut parser = Parser(inner);
    let start = parser.extend(Path::default())?;
    let parsed = if parser.eat(',') {
        parser.range(start)?
    } else {
        Reference { start, end: None }
    };
    if !parser.0.is_empty() {
        return Err(INVALID);
    }
    Ok(parsed)
}
