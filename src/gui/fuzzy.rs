#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub score: i32,
    pub positions: Vec<usize>,
}

const BONUS_CONSECUTIVE: i32 = 16;
const BONUS_BOUNDARY: i32 = 12;
const PENALTY_GAP: i32 = -1;

fn is_separator(c: char) -> bool {
    matches!(c, '-' | '_' | '.' | '/' | '\\' | ' ')
}

fn fold(c: char) -> char {
    if is_separator(c) {
        ' '
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

pub fn match_score(haystack: &str, needle: &str) -> Option<Match> {
    let pattern: Vec<char> = needle.chars().map(fold).collect();
    if pattern.iter().all(|c| *c == ' ') {
        return None;
    }
    let hay: Vec<(usize, char)> = haystack
        .char_indices()
        .map(|(index, c)| (index, fold(c)))
        .collect();

    let mut positions = Vec::with_capacity(pattern.len());
    let mut score = 0;
    let mut next = 0;
    let mut had_previous = false;

    for wanted in pattern {
        let found = (next..hay.len()).find(|&index| hay[index].1 == wanted);
        let Some(found) = found else {
            if wanted == ' ' {
                continue;
            }
            return None;
        };
        let gap = found - next;
        score += PENALTY_GAP * gap as i32;
        if gap == 0 && had_previous {
            score += BONUS_CONSECUTIVE;
        }
        if found == 0 || is_separator(hay[found - 1].1) {
            score += BONUS_BOUNDARY;
        }
        positions.push(hay[found].0);
        next = found + 1;
        had_previous = true;
    }

    had_previous.then_some(Match { score, positions })
}
