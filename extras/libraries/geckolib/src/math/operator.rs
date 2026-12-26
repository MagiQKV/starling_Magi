//! Molang binary operators matching GeckoLib 26.3's `Operator` precedence and semantics.

/// A binary operator in a Molang expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Operator {
    /// `=` (precedence 1)
    Assign,
    /// `||` or `|` (precedence 2)
    Or,
    /// `&&` or `&` (precedence 3)
    And,
    /// `==` (precedence 4, epsilon `1e-5`)
    Equal,
    /// `!=` (precedence 4, epsilon `1e-5`)
    NotEqual,
    /// `<` (precedence 5)
    Lt,
    /// `<=` (precedence 5)
    Lte,
    /// `>` (precedence 5)
    Gt,
    /// `>=` (precedence 5)
    Gte,
    /// `+` (precedence 6)
    Add,
    /// `-` (precedence 6)
    Sub,
    /// `*` (precedence 7)
    Mul,
    /// `/` (precedence 7, `b == 0` yields `a` per GeckoLib `Operator.DIV`)
    Div,
    /// `%` (precedence 7, `b == 0` yields `a` per GeckoLib `Operator.MOD`)
    Mod,
    /// `^` (precedence 8)
    Pow,
}

impl Operator {
    /// Maximum length in bytes of any operator symbol.
    pub const MAX_LEN: usize = 2;

    /// Look up an operator by its exact symbol (including `|` and `&` aliases).
    pub fn from_symbol(symbol: &str) -> Option<Self> {
        match symbol {
            "=" => Some(Self::Assign),
            "||" | "|" => Some(Self::Or),
            "&&" | "&" => Some(Self::And),
            "==" => Some(Self::Equal),
            "!=" => Some(Self::NotEqual),
            "<" => Some(Self::Lt),
            "<=" => Some(Self::Lte),
            ">" => Some(Self::Gt),
            ">=" => Some(Self::Gte),
            "+" => Some(Self::Add),
            "-" => Some(Self::Sub),
            "*" => Some(Self::Mul),
            "/" => Some(Self::Div),
            "%" => Some(Self::Mod),
            "^" => Some(Self::Pow),
            _ => None,
        }
    }

    /// Canonical symbol string for this operator.
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Assign => "=",
            Self::Or => "||",
            Self::And => "&&",
            Self::Equal => "==",
            Self::NotEqual => "!=",
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Gt => ">",
            Self::Gte => ">=",
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Mod => "%",
            Self::Pow => "^",
        }
    }

    /// Numeric precedence matching GeckoLib's `Operator.precedence`.
    pub const fn precedence(self) -> u8 {
        match self {
            Self::Assign => 1,
            Self::Or => 2,
            Self::And => 3,
            Self::Equal | Self::NotEqual => 4,
            Self::Lt | Self::Lte | Self::Gt | Self::Gte => 5,
            Self::Add | Self::Sub => 6,
            Self::Mul | Self::Div | Self::Mod => 7,
            Self::Pow => 8,
        }
    }

    /// Whether `ch` can start or be part of an operator or expression delimiter (`?`, `:`, `,`).
    pub const fn is_operative_char(ch: char) -> bool {
        matches!(
            ch,
            '=' | '|' | '&' | '!' | '<' | '>' | '+' | '-' | '*' | '/' | '%' | '^' | '?' | ':' | ','
        )
    }

    /// Evaluate this operator on two operands, matching GeckoLib 26.3's `Operator.compute`.
    pub fn compute(self, a: f64, b: f64) -> f64 {
        match self {
            Self::Assign => 0.0,
            Self::Or => {
                if a != 0.0 || b != 0.0 {
                    1.0
                } else {
                    0.0
                }
            }
            Self::And => {
                if a != 0.0 && b != 0.0 {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Equal => {
                if (a - b).abs() < 0.00001 {
                    1.0
                } else {
                    0.0
                }
            }
            Self::NotEqual => {
                if (a - b).abs() >= 0.00001 {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Lt => {
                if a < b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Lte => {
                if a <= b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Gt => {
                if a > b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Gte => {
                if a >= b {
                    1.0
                } else {
                    0.0
                }
            }
            Self::Add => a + b,
            Self::Sub => a - b,
            Self::Mul => a * b,
            Self::Div => {
                if b == 0.0 {
                    a
                } else {
                    a / b
                }
            }
            Self::Mod => {
                if b == 0.0 {
                    a
                } else {
                    a % b
                }
            }
            Self::Pow => mod_api::java_math::pow(a, b),
        }
    }
}
