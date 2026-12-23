//! Math typed into number fields, as in Unreal: `10*2`, `(1+2)/3`, `2pi`, `tau/4`, `sqrt(2)`. A field whose text starts
//! with `*`, `/`, `+`, `^` or `%` applies it to the field's value, so `*2` doubles it whether or not the number is still
//! in the box.

use eframe::egui;
use egui::emath::Numeric;
use std::ops::RangeInclusive;

/// A drag value whose typed text is read as math.
pub fn drag<Num: Numeric>(value: &mut Num) -> egui::DragValue<'_> {
    let current = value.to_f64();
    egui::DragValue::new(value).custom_parser(move |s| eval_from(s, current))
}

/// `drag` that refuses a typed value below `min` (a 0 where only more than 0 makes sense), so the field keeps its old
/// value instead of clamping up to the minimum.
pub fn drag_at_least<Num: Numeric>(value: &mut Num, min: f64) -> egui::DragValue<'_> {
    let current = value.to_f64();
    egui::DragValue::new(value).custom_parser(move |s| eval_from(s, current).filter(|v| *v >= min as f32 as f64))
}

/// A slider whose number box reads typed text as math.
pub fn slider<Num: Numeric>(value: &mut Num, range: RangeInclusive<Num>) -> egui::Slider<'_> {
    let current = value.to_f64();
    egui::Slider::new(value, range).custom_parser(move |s| eval_from(s, current))
}

/// `slider` that typing can take past either end, but not below `min`: such a text leaves the value alone, so the 0 at the
/// start of a typed 0.05 does nothing.
pub fn open_slider<Num: Numeric>(value: &mut Num, range: RangeInclusive<Num>, min: f64) -> egui::Slider<'_> {
    let current = value.to_f64();
    egui::Slider::new(value, range).clamping(egui::SliderClamping::Never).custom_parser(move |s| eval_from(s, current).filter(|v| *v >= min as f32 as f64))
}

/// `text` as math, with a leading operator applied to `current`.
pub fn eval_from(text: &str, current: f64) -> Option<f64> {
    let t = text.trim_start();
    if t.starts_with(['*', '/', '+', '^', '%', '×', '÷']) { eval(&format!("({current}){t}")) } else { eval(text) }
}

/// `text` as math: + - * / % ^, brackets, pi, tau, e, a few functions, and a number before a name or bracket multiplies
/// it (`2pi`). None when it does not read or is not finite.
pub fn eval(text: &str) -> Option<f64> {
    let chars: Vec<char> = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '−' => '-',
            '×' => '*',
            '÷' => '/',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    let mut p = Parser { s: &chars, i: 0 };
    let v = p.sum()?;
    (p.i == chars.len() && v.is_finite()).then_some(v)
}

struct Parser<'a> {
    s: &'a [char],
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        self.i += hit as usize;
        hit
    }

    fn sum(&mut self) -> Option<f64> {
        let mut v = self.product()?;
        loop {
            if self.eat('+') {
                v += self.product()?;
            } else if self.eat('-') {
                v -= self.product()?;
            } else {
                return Some(v);
            }
        }
    }

    fn product(&mut self) -> Option<f64> {
        let mut v = self.signed()?;
        loop {
            if self.eat('*') {
                v *= self.signed()?;
            } else if self.eat('/') {
                v /= self.signed()?;
            } else if self.eat('%') {
                v = v.rem_euclid(self.signed()?);
            } else if matches!(self.peek(), Some(c) if c == '(' || c.is_ascii_alphabetic()) {
                // A number right before a name or a bracket multiplies it: 2pi, 3(1+1).
                v *= self.power()?;
            } else {
                return Some(v);
            }
        }
    }

    fn signed(&mut self) -> Option<f64> {
        if self.eat('-') {
            return Some(-self.signed()?);
        }
        self.eat('+');
        self.power()
    }

    /// Right-associative, and above the sign: -2^2 is -4.
    fn power(&mut self) -> Option<f64> {
        let base = self.atom()?;
        if self.eat('^') { Some(base.powf(self.signed()?)) } else { Some(base) }
    }

    fn atom(&mut self) -> Option<f64> {
        let c = self.peek()?;
        if self.eat('(') {
            let v = self.sum()?;
            return self.eat(')').then_some(v);
        }
        if c.is_ascii_digit() || c == '.' {
            let start = self.i;
            while matches!(self.peek(), Some(c) if c.is_ascii_digit() || c == '.') {
                self.i += 1;
            }
            // An exponent: 1e3, 2.5e-2 (an `e` not followed by digits is Euler's number, multiplied in).
            if self.peek() == Some('e') {
                let mut j = self.i + 1;
                if matches!(self.s.get(j), Some('+' | '-')) {
                    j += 1;
                }
                if matches!(self.s.get(j), Some(c) if c.is_ascii_digit()) {
                    self.i = j;
                    while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                        self.i += 1;
                    }
                }
            }
            return self.s[start..self.i].iter().collect::<String>().parse().ok();
        }
        if c.is_ascii_alphabetic() {
            let start = self.i;
            while matches!(self.peek(), Some(c) if c.is_ascii_alphabetic() || c.is_ascii_digit()) {
                self.i += 1;
            }
            let name: String = self.s[start..self.i].iter().collect();
            let constant = match name.as_str() {
                "pi" => Some(std::f64::consts::PI),
                "tau" => Some(std::f64::consts::TAU),
                "e" => Some(std::f64::consts::E),
                _ => None,
            };
            if let Some(v) = constant {
                return Some(v);
            }
            let f: fn(f64) -> f64 = match name.as_str() {
                "sqrt" => f64::sqrt,
                "abs" => f64::abs,
                "sin" => f64::sin,
                "cos" => f64::cos,
                "tan" => f64::tan,
                "floor" => f64::floor,
                "ceil" => f64::ceil,
                "round" => f64::round,
                "ln" => f64::ln,
                "log" => f64::log10,
                "exp" => f64::exp,
                "rad" => f64::to_radians,
                "deg" => f64::to_degrees,
                _ => return None,
            };
            if !self.eat('(') {
                return None;
            }
            let v = self.sum()?;
            return self.eat(')').then(|| f(v));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(text: &str, want: f64) {
        let got = eval(text).unwrap_or_else(|| panic!("{text} did not read"));
        assert!((got - want).abs() < 1e-9, "{text}: {got} vs {want}");
    }

    #[test]
    fn reads_plain_numbers_like_egui() {
        near("123", 123.0);
        near(" 1.23 ", 1.23);
        near("1 234 567", 1234567.0);
        near("-1.23", -1.23);
        near("−1.23", -1.23);
        near("1e3", 1000.0);
        near("2.5e-2", 0.025);
        near(".5", 0.5);
    }

    #[test]
    fn reads_math() {
        near("10*2", 20.0);
        near("10/2", 5.0);
        near("1+2*3", 7.0);
        near("(1+2)*3", 9.0);
        near("2^3^2", 512.0);
        near("-2^2", -4.0);
        near("7%3", 1.0);
        near("-7%3", 2.0);
        near("2*-3", -6.0);
        near("sqrt(16)+abs(-1)", 5.0);
        near("deg(pi)", 180.0);
    }

    #[test]
    fn reads_pi_and_tau() {
        near("pi", std::f64::consts::PI);
        near("PI", std::f64::consts::PI);
        near("tau", std::f64::consts::TAU);
        near("tau/4", std::f64::consts::FRAC_PI_2);
        near("2pi", std::f64::consts::TAU);
        near("3(1+1)", 6.0);
        near("2e", 2.0 * std::f64::consts::E);
    }

    #[test]
    fn a_leading_operator_applies_to_the_value() {
        assert_eq!(eval_from("*2", 10.0), Some(20.0));
        assert_eq!(eval_from("/2", 10.0), Some(5.0));
        assert_eq!(eval_from("+1", 10.0), Some(11.0));
        assert_eq!(eval_from("^2", -3.0), Some(9.0));
        assert_eq!(eval_from("-2", 10.0), Some(-2.0));
        assert_eq!(eval_from("10*2", 3.0), Some(20.0));
    }

    #[test]
    fn rejects_junk() {
        for t in ["", "abc", "1+", "(1", "1/0", "sqrt 2", "1..2", "pi("] {
            assert_eq!(eval(t), None, "{t}");
        }
    }
}
