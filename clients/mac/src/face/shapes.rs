//! The parts' lines, as the Android app draws them
//! (`clients/android/.../badge/Face.kt`): in a 100-unit square, the head a
//! circle of radius 22 at (50, 54) on a pointed-top hexagon. GPUI clips only
//! to rectangles, so the shapes that would cross the hexagon (the long hair,
//! the twin tails, the shoulders) end on its edges.

use gpui_kit::{PathBuilder, Pixels, Point, point, px};

/// Round its own centre, which the main agent wears at (66, 34), turned 12°.
pub const STAR: &str =
    "M0 -6.5 L1.9 -2.6 L6.2 -2 L3.1 1 L3.8 5.3 L0 3.3 L-3.8 5.3 L-3.1 1 L-6.2 -2 L-1.9 -2.6 Z";

/// A point of the board, in its units; the face's transform places it.
pub(super) fn pt(x: f32, y: f32) -> Point<Pixels> {
    point(px(x), px(y))
}

fn at(x: f32, y: f32) -> Point<Pixels> {
    pt(x, y)
}

/// Adds `d`, an SVG path of the commands M, L, H, V, Q and Z, absolute or
/// relative, to `builder`, in the board's units, and says whether it read
/// all of `d`. The shapes above are its only input, and a test reads each one
/// to the end.
pub fn trace(builder: &mut PathBuilder, d: &str) -> bool {
    let mut tokens = Tokens::new(d);
    let (mut x, mut y) = (0.0_f32, 0.0_f32);
    let (mut start_x, mut start_y) = (0.0_f32, 0.0_f32);
    let mut command = 'M';
    while let Some(next) = tokens.command_or_number() {
        if let Token::Command(letter) = next {
            command = letter;
            if letter.eq_ignore_ascii_case(&'z') {
                builder.close();
                (x, y) = (start_x, start_y);
                continue;
            }
        } else {
            tokens.put_back(next);
        }
        let relative = command.is_ascii_lowercase();
        let (dx, dy) = if relative { (x, y) } else { (0.0, 0.0) };
        match command.to_ascii_uppercase() {
            'M' | 'L' => {
                let (Some(nx), Some(ny)) = (tokens.number(), tokens.number()) else {
                    return false;
                };
                (x, y) = (nx + dx, ny + dy);
                if command.eq_ignore_ascii_case(&'m') {
                    builder.move_to(at(x, y));
                    (start_x, start_y) = (x, y);
                    // Pairs after a move are lines, as SVG reads them.
                    command = if relative { 'l' } else { 'L' };
                } else {
                    builder.line_to(at(x, y));
                }
            }
            'H' => {
                let Some(nx) = tokens.number() else {
                    return false;
                };
                x = nx + dx;
                builder.line_to(at(x, y));
            }
            'V' => {
                let Some(ny) = tokens.number() else {
                    return false;
                };
                y = ny + dy;
                builder.line_to(at(x, y));
            }
            'Q' => {
                let (Some(cx), Some(cy), Some(nx), Some(ny)) = (
                    tokens.number(),
                    tokens.number(),
                    tokens.number(),
                    tokens.number(),
                ) else {
                    return false;
                };
                let control = at(cx + dx, cy + dy);
                (x, y) = (nx + dx, ny + dy);
                builder.curve_to(at(x, y), control);
            }
            _ => return false,
        }
    }
    tokens.read_all()
}

/// Adds an ellipse round (`cx`, `cy`) to `builder`, as four cubic curves.
pub fn ellipse(builder: &mut PathBuilder, (cx, cy): (f32, f32), (rx, ry): (f32, f32)) {
    // How far a cubic's controls sit along the tangent to follow a quarter circle.
    const K: f32 = 0.552_284_8;
    let (kx, ky) = (rx * K, ry * K);
    builder.move_to(at(cx + rx, cy));
    builder.cubic_bezier_to(at(cx, cy + ry), at(cx + rx, cy + ky), at(cx + kx, cy + ry));
    builder.cubic_bezier_to(at(cx - rx, cy), at(cx - kx, cy + ry), at(cx - rx, cy + ky));
    builder.cubic_bezier_to(at(cx, cy - ry), at(cx - rx, cy - ky), at(cx - kx, cy - ry));
    builder.cubic_bezier_to(at(cx + rx, cy), at(cx + kx, cy - ry), at(cx + rx, cy - ky));
    builder.close();
}

/// Adds a rectangle from (`x`, `y`) of `w` by `h` with corners of radius `r`
/// to `builder`.
pub fn round_rect(builder: &mut PathBuilder, (x, y): (f32, f32), (w, h): (f32, f32), r: f32) {
    let (right, bottom) = (x + w, y + h);
    builder.move_to(at(x + r, y));
    builder.line_to(at(right - r, y));
    builder.curve_to(at(right, y + r), at(right, y));
    builder.line_to(at(right, bottom - r));
    builder.curve_to(at(right - r, bottom), at(right, bottom));
    builder.line_to(at(x + r, bottom));
    builder.curve_to(at(x, bottom - r), at(x, bottom));
    builder.line_to(at(x, y + r));
    builder.curve_to(at(x + r, y), at(x, y));
    builder.close();
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token {
    Command(char),
    Number(f32),
}

struct Tokens<'a> {
    rest: &'a str,
    back: Option<Token>,
    /// Whether a number would not read.
    broken: bool,
}

impl<'a> Tokens<'a> {
    const fn new(d: &'a str) -> Self {
        Self {
            rest: d,
            back: None,
            broken: false,
        }
    }

    const fn put_back(&mut self, token: Token) {
        self.back = Some(token);
    }

    fn command_or_number(&mut self) -> Option<Token> {
        if let Some(token) = self.back.take() {
            return Some(token);
        }
        self.rest = self
            .rest
            .trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        let first = self.rest.chars().next()?;
        if first.is_ascii_alphabetic() {
            self.rest = &self.rest[1..];
            return Some(Token::Command(first));
        }
        // A number runs to the next separator, letter, or sign after its start.
        let end = self
            .rest
            .char_indices()
            .skip(1)
            .find(|&(_, c)| c.is_whitespace() || c == ',' || c == '-' || c.is_ascii_alphabetic())
            .map_or(self.rest.len(), |(at, _)| at);
        let (number, rest) = self.rest.split_at(end);
        self.rest = rest;
        let parsed = number.parse().ok().map(Token::Number);
        self.broken |= parsed.is_none();
        parsed
    }

    /// Whether everything was read, and read as commands and numbers.
    fn read_all(&self) -> bool {
        !self.broken && self.back.is_none() && self.rest.trim().is_empty()
    }

    fn number(&mut self) -> Option<f32> {
        match self.command_or_number()? {
            Token::Number(value) => Some(value),
            command @ Token::Command(_) => {
                self.put_back(command);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::PathBuilder;

    use super::{Token, Tokens, trace};

    /// Every shape the face draws, by name.
    const SHAPES: [(&str, &str); 1] = [("STAR", super::STAR)];

    #[test]
    fn every_shape_reads_to_its_end_and_builds() {
        for (name, d) in SHAPES {
            let mut builder = PathBuilder::fill();
            assert!(trace(&mut builder, d), "{name} reads to its end");
            assert!(builder.build().is_ok(), "{name} builds");
        }
        for broken in ["M1 2 L3", "M1 2 C3 4 5 6", "M1 2 L3 x4", "M1 2 L3 4 1.2.3"] {
            assert!(
                !trace(&mut PathBuilder::fill(), broken),
                "{broken} does not read"
            );
        }
    }

    #[test]
    fn a_path_reads_as_its_commands_and_numbers() {
        let mut tokens = Tokens::new("M37.5 49 q4 -3 8-0.5Z");
        let read: Vec<Token> = std::iter::from_fn(|| tokens.command_or_number()).collect();
        assert_eq!(
            read,
            [
                Token::Command('M'),
                Token::Number(37.5),
                Token::Number(49.),
                Token::Command('q'),
                Token::Number(4.),
                Token::Number(-3.),
                Token::Number(8.),
                Token::Number(-0.5),
                Token::Command('Z'),
            ]
        );
    }
}
