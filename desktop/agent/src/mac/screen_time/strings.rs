//! The words System Settings uses, in every language that macOS ships. Controls are found by
//! these words, so a language set only for System Settings works too. Text read from the
//! screen is NEVER kept here.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::Hash;
use std::io;
use std::path::Path;
use std::sync::OnceLock;

use plist::{Dictionary, Value};

const BUNDLES: [&str; 7] = [
    "/System/Library/ExtensionKit/Extensions/ScreenTimePreferencesExtension.appex/Contents/Resources",
    "/System/Library/PrivateFrameworks/ScreenTimeSettingsServicesUI.framework/Resources",
    "/System/Library/PrivateFrameworks/ScreenTimeSettingsUI.framework/Resources",
    "/System/Library/PrivateFrameworks/ScreenTimeUI.framework/Resources",
    "/System/Library/PrivateFrameworks/ScreenTimeCore.framework/Resources",
    "/System/Library/PrivateFrameworks/CloudFamilyRestrictions.framework/Resources",
    "/System/Library/PrivateFrameworks/ScreenTimeServiceUI.framework/Versions/A/XPCServices/ScreenTimeViewService.xpc/Contents/Resources",
];
const TABLES: [&str; 2] = ["Localizable", "Restrictions"];

/// What a Screen Time passcode window asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Stage {
    /// The current code, before a new one.
    AuthenticateChange,
    /// The current code, to change a setting.
    Authenticate,
    Create,
    Confirm,
    /// An Apple Account that can reset the code.
    Recovery,
    ConfirmRecoverySkip,
}

const STAGES: [(Stage, &[&str]); 6] = [
    (
        Stage::AuthenticateChange,
        &[
            "AuthenticateToUpdatePasscodeHelpText",
            "Enter old Screen Time passcode",
        ],
    ),
    (
        Stage::Authenticate,
        &[
            "AuthenticateToSetOrRemovePasscodeHelpText",
            "Enter Screen Time Passcode",
            "Enter passcode to change this setting.",
        ],
    ),
    (
        Stage::Create,
        &[
            "SetPasscodeHelpText",
            "UpdatePasscodeHelpText",
            "Set a Screen Time Passcode",
            "Enter new Screen Time passcode",
        ],
    ),
    (
        Stage::Confirm,
        &[
            "VerifySetPasscodeHelpText",
            "VerifyUpdatePasscodeHelpText",
            "Re-enter Screen Time Passcode",
            "Re-enter new Screen Time passcode",
        ],
    ),
    (
        Stage::Recovery,
        &["RecoveryAppleIDAlertTitle", "Screen Time Passcode Recovery"],
    ),
    (
        Stage::ConfirmRecoverySkip,
        &[
            "RecoveryAppleIDAlertConfirmSkipMessage",
            "RecoveryAppleIDAlertConfirmSkipMessageChild",
        ],
    ),
];

/// Apple's website filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum WebFilter {
    Off,
    LimitAdult,
    ApprovedOnly,
}

const FILTERS: [(WebFilter, &[&str]); 3] = [
    (
        WebFilter::Off,
        &[
            "UnrestrictedAccessSpecifierName",
            "Unrestricted",
            "Full Web Access",
        ],
    ),
    (
        WebFilter::LimitAdult,
        &["LimitAdultWebsitesSpecifierName", "Limit Adult Websites"],
    ),
    (
        WebFilter::ApprovedOnly,
        &[
            "AllowedWebsitesSpecifierName",
            "Approved Websites Only",
            "Only Approved Websites",
        ],
    ),
];

pub(super) struct Strings {
    values: HashMap<String, HashSet<String>>,
    known: HashSet<String>,
    /// The bundles that could not be read, each with the error, for the report.
    pub(super) unread: Vec<String>,
}

fn only<T: Eq + Hash + Copy>(values: impl IntoIterator<Item = T>) -> Option<T> {
    let mut values = values.into_iter().collect::<HashSet<T>>().into_iter();
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

impl Strings {
    pub(super) fn installed() -> &'static Self {
        static INSTALLED: OnceLock<Strings> = OnceLock::new();
        INSTALLED.get_or_init(|| {
            let mut values = HashMap::new();
            let unread = BUNDLES
                .iter()
                .filter_map(|bundle| {
                    let error = collect_bundle(Path::new(bundle), &mut values).err()?;
                    Some(format!("{bundle}: {error}"))
                })
                .collect();
            Self {
                unread,
                ..Self::new(values)
            }
        })
    }

    fn new(values: HashMap<String, HashSet<String>>) -> Self {
        let known = values.values().flatten().cloned().collect();
        Self {
            values,
            known,
            unread: Vec::new(),
        }
    }

    pub(super) fn known(&self, label: &str) -> bool {
        self.known.contains(label)
    }

    pub(super) fn matches(&self, text: &str, keys: &[&str]) -> bool {
        let text = text.trim();
        !text.is_empty()
            && keys
                .iter()
                .any(|key| self.values.get(*key).is_some_and(|set| set.contains(text)))
    }

    pub(super) fn row_matches(&self, text: &str, keys: &[&str]) -> bool {
        self.matches(text, keys)
            || row_parts(text)
                .next()
                .is_some_and(|first| self.matches(first, keys))
    }

    /// The single value that the labels of a row name.
    fn row_value<T: Eq + Hash + Copy>(
        &self,
        labels: &[String],
        decode: impl Fn(&str) -> Option<T>,
    ) -> Option<T> {
        only(
            labels
                .iter()
                .flat_map(|label| row_parts(label))
                .filter_map(decode),
        )
    }

    pub(super) fn web_filter(&self, labels: &[String]) -> Option<WebFilter> {
        self.row_value(labels, |label| {
            only(
                FILTERS
                    .iter()
                    .filter(|(_, keys)| self.matches(label, keys))
                    .map(|(filter, _)| *filter),
            )
        })
    }

    /// The stage that every recognized label agrees on. Some languages use one text for two
    /// stages; `expected` then decides.
    pub(super) fn stage(&self, labels: &[String], expected: Option<Stage>) -> Option<Stage> {
        let mut meanings = labels
            .iter()
            .map(|label| {
                STAGES
                    .iter()
                    .filter(|(_, keys)| self.matches(label, keys))
                    .map(|(stage, _)| *stage)
                    .collect::<HashSet<_>>()
            })
            .filter(|stages| !stages.is_empty());
        let first = meanings.next()?;
        let stages = meanings.fold(first, |all, next| {
            all.intersection(&next).copied().collect()
        });
        only(
            stages
                .into_iter()
                .filter(|stage| expected.is_none_or(|expected| expected == *stage)),
        )
    }
}

/// System Settings joins a row's title and its values into one text.
pub(super) fn row_parts(text: &str) -> impl Iterator<Item = &str> {
    text.split([',', '،', '、', '，'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
}

fn collect_bundle(
    resources: &Path,
    values: &mut HashMap<String, HashSet<String>>,
) -> io::Result<()> {
    for table in TABLES {
        // One file with every language.
        if let Some(languages) = dictionary(&resources.join(format!("{table}.loctable"))) {
            for language in languages.values().filter_map(Value::as_dictionary) {
                collect(language, values);
            }
        }
    }
    for folder in fs::read_dir(resources)?.flatten().map(|entry| entry.path()) {
        if folder.extension().is_some_and(|it| it == "lproj") {
            for table in TABLES {
                if let Some(language) = dictionary(&folder.join(format!("{table}.strings"))) {
                    collect(&language, values);
                }
            }
        }
    }
    Ok(())
}

fn dictionary(path: &Path) -> Option<Dictionary> {
    Value::from_file(path).ok()?.into_dictionary()
}

fn collect(language: &Dictionary, values: &mut HashMap<String, HashSet<String>>) {
    for (key, text) in language {
        if let Some(text) = text.as_string().map(str::trim).filter(|it| !it.is_empty()) {
            values
                .entry(key.clone())
                .or_default()
                .insert(text.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_words_of_this_macos_version() {
        let strings = Strings::installed();
        assert_eq!(
            strings.web_filter(&["Access to Web Content, Limit Adult Websites"].map(String::from)),
            Some(WebFilter::LimitAdult)
        );
        assert_eq!(
            strings.web_filter(&["Something else"].map(String::from)),
            None
        );
        for (stage, keys) in STAGES {
            let words: Vec<_> = keys
                .iter()
                .filter_map(|key| strings.values.get(*key))
                .flatten()
                .collect();
            assert!(!words.is_empty(), "no words for {stage:?}");
            for word in words {
                assert_eq!(
                    strings.stage(std::slice::from_ref(word), Some(stage)),
                    Some(stage),
                    "{word}"
                );
            }
        }
    }

    #[test]
    fn refuses_labels_that_disagree() {
        let strings = Strings::new(HashMap::from([
            ("SetPasscodeHelpText".into(), HashSet::from(["Same".into()])),
            (
                "VerifySetPasscodeHelpText".into(),
                HashSet::from(["Same".into(), "Again".into()]),
            ),
        ]));
        assert_eq!(strings.stage(&["Same"].map(String::from), None), None);
        assert_eq!(
            strings.stage(&["Same"].map(String::from), Some(Stage::Create)),
            Some(Stage::Create)
        );
        assert_eq!(
            strings.stage(&["Same", "Again", "other"].map(String::from), None),
            Some(Stage::Confirm)
        );
    }
}
