//! What a mission needs besides fighting: a list of steps, one a line (`plans/MESH.txt`). World
//! units are 512 a cell, as in the map's script (`m2bot DATA --actions MESH` lists it, with the
//! units' numbers and places).
//!
//!     go X Y [R]         walk there, fighting what comes near, until within R (2048)
//!     march X Y [R]      as `go`, fighting nothing
//!     clear X Y R        as `go`, then until no enemy is left within R of it
//!     guard ID [X Y R]   stay with a unit and fight what comes near, until it is within R of X, Y
//!                        (without a place: to the end)
//!     hunt               go for the nearest enemy until none is left on the map
//!     kill ID...         go for the nearest of these units, and nothing else, until all are
//!                        dead (12 at most)
//!     hold TICKS         stay and fight for so long

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    Go((i32, i32), i32),
    March((i32, i32), i32),
    Clear((i32, i32), i32),
    Guard(u32, Option<((i32, i32), i32)>),
    Hunt,
    /// The units, then zeros.
    Kill([u32; 12]),
    Hold(u32),
}

/// The plan of the map `name`, if it has one.
pub fn of(name: &str) -> &'static str {
    match name {
        "03hp" => include_str!("../plans/03hp.txt"),
        "ink3" => include_str!("../plans/ink3.txt"),
        "le3e" => include_str!("../plans/le3e.txt"),
        // Each unit against its nearest enemy wins these more often than all against one.
        "10la" | "14tr" | "17dm" | "24b2" => "hunt",
        _ => "",
    }
}

pub fn parse(text: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        let mut words = line.split_whitespace();
        let Some(verb) = words.next() else { continue };
        let numbers: Vec<i32> = words
            .map(|w| w.parse().map_err(|_| format!("line {}: {w}", i + 1)))
            .collect::<Result<_, _>>()?;
        steps.push(match (verb, &numbers[..]) {
            ("go", &[x, y]) => Step::Go((x, y), 2048),
            ("go", &[x, y, r]) => Step::Go((x, y), r),
            ("march", &[x, y]) => Step::March((x, y), 2048),
            ("march", &[x, y, r]) => Step::March((x, y), r),
            ("clear", &[x, y, r]) => Step::Clear((x, y), r),
            ("guard", &[id]) => Step::Guard(id as u32, None),
            ("guard", &[id, x, y, r]) => Step::Guard(id as u32, Some(((x, y), r))),
            ("hunt", &[]) => Step::Hunt,
            ("kill", ids @ [_, ..]) if ids.len() <= 12 => {
                let mut units = [0; 12];
                for (u, &id) in units.iter_mut().zip(ids) {
                    *u = id as u32;
                }
                Step::Kill(units)
            }
            ("hold", &[ticks]) => Step::Hold(ticks as u32),
            _ => return Err(format!("line {}: {line}", i + 1)),
        });
    }
    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_parse() {
        let plan = parse(
            "# a note\ngo 1 2\nmarch 1 2 3\nclear 3 4 5 # and\n\nguard 6\nguard 6 7 8 9\nhunt\nkill 1 2\nhold 10",
        );
        let expected = [
            Step::Go((1, 2), 2048),
            Step::March((1, 2), 3),
            Step::Clear((3, 4), 5),
            Step::Guard(6, None),
            Step::Guard(6, Some(((7, 8), 9))),
            Step::Hunt,
            Step::Kill([1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Step::Hold(10),
        ];
        assert_eq!(plan.unwrap(), expected);
        assert!(parse("go 1").is_err() && parse("dance").is_err());
        for map in ["03hp", "ink3", "le3e"] {
            assert!(!parse(of(map)).unwrap().is_empty());
        }
    }
}
