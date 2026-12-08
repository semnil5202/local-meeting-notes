use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dictionary {
    pub max_distance: u8,
    pub rules: Vec<Rule>,
}

#[derive(Deserialize, Serialize)]
pub struct Rule {
    pub aliases: Vec<String>,
    pub replacement: String,
}

impl Dictionary {
    pub fn normalize(mut self) -> Result<Self> {
        if self.max_distance > 9 {
            return Err("글자 차이는 1부터 9까지 입력해 주세요.".into());
        }
        for rule in &mut self.rules {
            rule.replacement = rule.replacement.trim().to_owned();
            if rule.replacement.is_empty() {
                return Err("바꿔 쓸 단어를 입력해 주세요.".into());
            }
            if rule.replacement.contains(['\r', '\n', '\0']) {
                return Err("바꿔 쓸 단어는 한 줄로 입력해 주세요.".into());
            }
            let mut seen = HashSet::new();
            rule.aliases = std::mem::take(&mut rule.aliases)
                .into_iter()
                .map(|alias| alias.trim().to_owned())
                .filter(|alias| !alias.is_empty() && seen.insert(alias.clone()))
                .collect();
            if rule.aliases.is_empty() {
                return Err("교정할 단어를 입력해 주세요.".into());
            }
            if rule.aliases.iter().any(|alias| {
                !has_minimum_length(alias)
                    || alias.contains(['\r', '\n', '\0'])
                    || !alias.starts_with(char::is_alphanumeric)
                    || !alias.ends_with(char::is_alphanumeric)
            }) {
                return Err(
                    "교정할 단어는 글자나 숫자로 시작하고 끝나야 하며, 두 글자 이상 입력해 주세요."
                        .into(),
                );
            }
        }
        Ok(self)
    }
}

#[derive(Default)]
struct Matches<'a> {
    exact: HashMap<String, Option<&'a str>>,
    fuzzy: Vec<(Vec<char>, Option<&'a str>)>,
}

pub struct Corrector<'a> {
    by_words: BTreeMap<usize, Matches<'a>>,
    replacements: HashSet<String>,
    max_distance: usize,
}

impl<'a> Corrector<'a> {
    pub fn new(dictionary: &'a Dictionary) -> Self {
        let mut by_words = BTreeMap::<usize, Matches>::new();
        let mut replacements = HashSet::new();
        for rule in &dictionary.rules {
            replacements.insert(match_key(&rule.replacement));
            for alias in &rule.aliases {
                let key = match_key(alias);
                let matches = by_words.entry(words(&key).len()).or_default();
                let replacement = rule.replacement.as_str();
                matches
                    .exact
                    .entry(key)
                    .and_modify(|existing| {
                        if *existing != Some(replacement) {
                            *existing = None;
                        }
                    })
                    .or_insert(Some(replacement));
            }
        }
        if dictionary.max_distance > 0 {
            for matches in by_words.values_mut() {
                matches.fuzzy = matches
                    .exact
                    .iter()
                    .map(|(alias, &replacement)| (alias.chars().collect(), replacement))
                    .collect();
            }
        }
        Self {
            by_words,
            replacements,
            max_distance: usize::from(dictionary.max_distance),
        }
    }

    pub fn correct(&self, text: &str) -> Option<String> {
        if self.by_words.is_empty() {
            return None;
        }
        let words = words(text);
        let mut output = String::new();
        let mut copied = 0;
        let mut index = 0;
        while index < words.len() {
            if let Some((end, replacement)) = self.find(text, &words, index) {
                let start = words[index].start;
                let stop = words[end - 1].end;
                if let Some(replacement) = replacement.filter(|value| *value != &text[start..stop])
                {
                    output.push_str(&text[copied..start]);
                    output.push_str(replacement);
                    copied = stop;
                }
                index = end;
            } else {
                index += 1;
            }
        }
        if copied == 0 {
            return None;
        }
        output.push_str(&text[copied..]);
        Some(output)
    }

    fn find(
        &self,
        text: &str,
        words: &[Range<usize>],
        index: usize,
    ) -> Option<(usize, Option<&'a str>)> {
        let mut best = None;
        let mut best_distance = self.max_distance;
        let mut already_correct = None;
        for (&count, matches) in self.by_words.range(..=words.len() - index).rev() {
            let end = index + count;
            let candidate = &text[words[index].start..words[end - 1].end];
            let key = match_key(candidate);
            if let Some(&replacement) = matches.exact.get(&key) {
                return Some((end, replacement));
            }
            if self.max_distance == 0
                || !has_minimum_length(candidate)
                || words[index..end].windows(2).any(|pair| {
                    !text[pair[0].end..pair[1].start]
                        .chars()
                        .all(char::is_whitespace)
                })
            {
                continue;
            }
            if self.replacements.contains(&key) {
                already_correct.get_or_insert((end, None));
                continue;
            }
            let chars: Vec<_> = key.chars().collect();
            for (alias, replacement) in &matches.fuzzy {
                let Some(distance) = distance_within(&chars, alias, best_distance) else {
                    continue;
                };
                match best {
                    Some((best_end, previous)) if distance == best_distance => {
                        if previous != *replacement {
                            best = Some((best_end, None));
                        }
                    }
                    _ => {
                        best_distance = distance;
                        best = Some((end, *replacement));
                    }
                }
            }
        }
        already_correct.or(best)
    }
}

fn match_key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn has_minimum_length(text: &str) -> bool {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .nth(1)
        .is_some()
}

fn words(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = None;
    for (offset, ch) in text.char_indices() {
        if ch.is_alphanumeric() {
            start.get_or_insert(offset);
        } else if let Some(first) = start.take() {
            ranges.push(first..offset);
        }
    }
    if let Some(first) = start {
        ranges.push(first..text.len());
    }
    ranges
}

fn distance_within(left: &[char], right: &[char], limit: usize) -> Option<usize> {
    if left.len().abs_diff(right.len()) > limit {
        return None;
    }
    let mut previous: Vec<_> = (0..=right.len()).collect();
    let mut row = vec![0; previous.len()];
    for (i, &a) in left.iter().enumerate() {
        row[0] = i + 1;
        for (j, &b) in right.iter().enumerate() {
            row[j + 1] = (row[j] + 1)
                .min(previous[j + 1] + 1)
                .min(previous[j] + usize::from(a != b));
        }
        if row.iter().all(|&distance| distance > limit) {
            return None;
        }
        std::mem::swap(&mut previous, &mut row);
    }
    let distance = previous[right.len()];
    (distance <= limit).then_some(distance)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(aliases: &[&str], replacement: &str) -> Rule {
        Rule {
            aliases: aliases.iter().map(|alias| (*alias).into()).collect(),
            replacement: replacement.into(),
        }
    }

    #[test]
    fn exact_aliases_use_separate_whole_matches() -> Result<()> {
        let dictionary = Dictionary {
            max_distance: 0,
            rules: vec![
                rule(&[" 캐노리콜 ", "캐리콜", "캐리콜"], " canonical "),
                rule(&["ge", "지에", "지에 데이터"], "GA"),
            ],
        }
        .normalize()?;
        assert_eq!(dictionary.rules[0].aliases, ["캐노리콜", "캐리콜"]);
        let corrector = Corrector::new(&dictionary);
        assert_eq!(
            corrector
                .correct("캐노리콜, 캐리콜, GE, 지에   데이터.")
                .as_deref(),
            Some("canonical, canonical, GA, GA.")
        );
        assert!(corrector.correct("캐노리컬, 캐노리콜러, target").is_none());
        Ok(())
    }

    #[test]
    fn fuzzy_matches_use_the_closest_unambiguous_rule() {
        let dictionary = Dictionary {
            max_distance: 1,
            rules: vec![
                rule(&["캐노리콜", "캐리콜"], "canonical"),
                rule(&["캐노리콘"], "다른 표기"),
                rule(&["지에"], "GA"),
                rule(&["신규 문서"], "새 문서"),
            ],
        };
        let corrector = Corrector::new(&dictionary);
        assert_eq!(corrector.correct("캐로리콜").as_deref(), Some("canonical"));
        assert_eq!(corrector.correct("캐노리콘").as_deref(), Some("다른 표기"));
        assert!(corrector.correct("캐노리컬 지 GA 신규, 문서").is_none());
        assert_eq!(corrector.correct("신규 문자").as_deref(), Some("새 문서"));
    }

    #[test]
    fn invalid_inputs_and_conflicting_exact_aliases_are_safe() {
        assert!(Dictionary {
            max_distance: 0,
            rules: vec![rule(&["지"], "GA")],
        }
        .normalize()
        .is_err());
        assert!(Dictionary {
            max_distance: 10,
            rules: Vec::new()
        }
        .normalize()
        .is_err());
        let dictionary = Dictionary {
            max_distance: 9,
            rules: vec![rule(&["지에"], "GA"), rule(&["지에"], "다른 표기")],
        };
        assert!(Corrector::new(&dictionary)
            .correct("지에 지예 지")
            .is_none());
    }
}
