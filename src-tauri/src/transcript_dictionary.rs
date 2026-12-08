use crate::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Dictionary {
    pub rules: Vec<Rule>,
}

#[derive(Deserialize, Serialize)]
pub struct Rule {
    pub aliases: Vec<String>,
    pub replacement: String,
}

impl Dictionary {
    pub fn normalize(mut self) -> Result<Self> {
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

pub struct Corrector<'a> {
    by_words: BTreeMap<usize, HashMap<String, Option<&'a str>>>,
}

impl<'a> Corrector<'a> {
    pub fn new(dictionary: &'a Dictionary) -> Self {
        let mut by_words = BTreeMap::<usize, HashMap<String, Option<&'a str>>>::new();
        for rule in &dictionary.rules {
            for alias in &rule.aliases {
                let key = match_key(alias);
                let matches = by_words.entry(words(&key).len()).or_default();
                let replacement = rule.replacement.as_str();
                matches
                    .entry(key)
                    .and_modify(|existing| {
                        if *existing != Some(replacement) {
                            *existing = None;
                        }
                    })
                    .or_insert(Some(replacement));
            }
        }
        Self { by_words }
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
            if let Some((end, replacement, particle)) = self.find(text, &words, index) {
                let start = words[index].start;
                let stop = words[end - 1].end;
                if let Some(replacement) =
                    replacement.filter(|value| *value != &text[start..stop - particle.len()])
                {
                    output.push_str(&text[copied..start]);
                    output.push_str(replacement);
                    output.push_str(particle);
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

    fn find<'text>(
        &self,
        text: &'text str,
        words: &[Range<usize>],
        index: usize,
    ) -> Option<(usize, Option<&'a str>, &'text str)> {
        let mut with_particle = None;
        for (&count, matches) in self.by_words.range(..=words.len() - index).rev() {
            let end = index + count;
            let candidate = &text[words[index].start..words[end - 1].end];
            let key = match_key(candidate);
            if let Some(&replacement) = matches.get(&key) {
                return Some((end, replacement, ""));
            }
            if with_particle.is_none() {
                let last_word = &text[words[end - 1].clone()];
                // Try the longest registered stem first when suffixes overlap.
                with_particle = last_word.char_indices().rev().find_map(|(offset, _)| {
                    if offset == 0 || !is_particle(&last_word[offset..]) {
                        return None;
                    }
                    let stem = match_key(&candidate[..candidate.len() - last_word.len() + offset]);
                    let particle = &last_word[offset..];
                    matches.get(&stem).map(|&value| (end, value, particle))
                });
            }
        }
        with_particle
    }
}

fn is_particle(text: &str) -> bool {
    matches!(
        text,
        "은" | "는"
            | "이"
            | "가"
            | "께서"
            | "을"
            | "를"
            | "의"
            | "에"
            | "에서"
            | "에게"
            | "한테"
            | "께"
            | "로"
            | "으로"
            | "부터"
            | "까지"
            | "에서부터"
            | "에게서"
            | "한테서"
            | "와"
            | "과"
            | "랑"
            | "이랑"
            | "하고"
            | "도"
            | "만"
            | "보다"
            | "처럼"
            | "만큼"
            | "마다"
            | "조차"
            | "마저"
            | "밖에"
            | "뿐"
            | "이나"
            | "나"
            | "이라도"
            | "라도"
            | "에는"
            | "에도"
            | "에서는"
            | "에서도"
            | "에서만"
            | "로는"
            | "으로는"
            | "로도"
            | "으로도"
            | "에게는"
            | "한테는"
            | "까지는"
            | "까지도"
    )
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
    fn old_dictionary_settings_keep_rules_without_fuzzy_matching() -> Result<()> {
        let dictionary: Dictionary = serde_json::from_str(
            r#"{"maxDistance":1,"rules":[{"aliases":["캐노리콜"],"replacement":"canonical"}]}"#,
        )?;
        let corrector = Corrector::new(&dictionary);
        assert_eq!(corrector.correct("캐노리콜").as_deref(), Some("canonical"));
        assert!(corrector.correct("캐로리콜").is_none());
        Ok(())
    }

    #[test]
    fn registered_terms_keep_particles() {
        let dictionary = Dictionary {
            rules: vec![
                rule(&["데이제이스"], "Day.js"),
                rule(&["데이제이스랑"], "명시적 교정"),
                rule(&["클라우드 플론트"], "CloudFront"),
            ],
        };
        let corrector = Corrector::new(&dictionary);
        assert_eq!(
            corrector
                .correct("데이제이스랑, 데이제이스에서는, 클라우드 플론트로도.")
                .as_deref(),
            Some("명시적 교정, Day.js에서는, CloudFront로도.")
        );
        assert_eq!(
            corrector.correct("데이제이스이랑").as_deref(),
            Some("Day.js이랑")
        );
        assert!(corrector.correct("데이제이스워크").is_none());
    }

    #[test]
    fn invalid_inputs_and_conflicting_exact_aliases_are_safe() {
        assert!(Dictionary {
            rules: vec![rule(&["지"], "GA")],
        }
        .normalize()
        .is_err());
        let dictionary = Dictionary {
            rules: vec![rule(&["지에"], "GA"), rule(&["지에"], "다른 표기")],
        };
        assert!(Corrector::new(&dictionary)
            .correct("지에 지예 지")
            .is_none());
    }
}
