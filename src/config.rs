//! User settings, read from `config.json` in the data directory.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::OnceLock;

/// Grades from best to worst.
pub const GRADES: [&str; 5] = ["S", "A", "B", "C", "D"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The lowest weapon grade that's KEEP; anything below is DELETE.
    pub keep_weapons: String,
    /// The lowest armor grade that's KEEP; anything below is DELETE. Exotics are always KEEP.
    pub keep_armor: String,
}

impl Default for Config {
    fn default() -> Self {
        Config { keep_weapons: "B".into(), keep_armor: "B".into() }
    }
}

impl Config {
    pub fn keeps_weapon(&self, grade: &str) -> bool {
        at_least(grade, &self.keep_weapons)
    }

    pub fn keeps_armor(&self, grade: &str) -> bool {
        at_least(grade, &self.keep_armor)
    }
}

fn level(grade: &str) -> Option<usize> {
    GRADES.iter().position(|g| g.eq_ignore_ascii_case(grade))
}

fn at_least(grade: &str, min: &str) -> bool {
    matches!((level(grade), level(min)), (Some(g), Some(m)) if g <= m)
}

pub fn path() -> PathBuf {
    crate::data::data_dir().join("config.json")
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// The loaded config, or the defaults if `load` hasn't run (as in tests).
pub fn get() -> &'static Config {
    CONFIG.get_or_init(Config::default)
}

/// Reads `config.json`, writing one with the defaults if there is none.
pub fn load() -> Result<&'static Config> {
    let path = path();
    let config = match std::fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let config = Config::default();
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, serde_json::to_string_pretty(&config)?)?;
            config
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    validate(&config).with_context(|| format!("in {}", path.display()))?;
    Ok(CONFIG.get_or_init(|| config))
}

fn validate(c: &Config) -> Result<()> {
    for (key, value) in [("keep_weapons", &c.keep_weapons), ("keep_armor", &c.keep_armor)] {
        if level(value).is_none() {
            bail!("{key} is {value:?}; expected one of {}", GRADES.join(", "));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thresholds() {
        let c = Config { keep_weapons: "S".into(), keep_armor: "b".into() };
        assert!(c.keeps_weapon("S"));
        assert!(!c.keeps_weapon("A"));
        assert!(c.keeps_armor("A") && c.keeps_armor("B") && !c.keeps_armor("C"));
        assert!(!c.keeps_weapon("?"));
    }

    #[test]
    fn parses_partial_and_rejects_bad_grades() {
        let c: Config = serde_json::from_str(r#"{ "keep_weapons": "S" }"#).unwrap();
        assert_eq!((c.keep_weapons.as_str(), c.keep_armor.as_str()), ("S", "B"));
        assert!(validate(&Config { keep_weapons: "X".into(), ..Config::default() }).is_err());
        assert!(serde_json::from_str::<Config>(r#"{ "keep": "S" }"#).is_err());
    }
}
