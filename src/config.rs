//! Versioned JSON documents, local to SnapIt because this crate deliberately
//! does not link `warpui-kit-*`. The contract matches the suite's platform
//! store: a top-level `schema_version`, atomic replacement, and a current-only
//! read. The store never translates an older or unversioned document; it
//! refuses it so the caller can fall back to defaults and leave the file alone.

use std::fmt;
use std::fs;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

pub const VERSION_KEY: &str = "schema_version";
pub const CURRENT_VERSION: u32 = 1;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Json(serde_json::Error),
    NotAnObject,
    Unversioned,
    Older { found: u64, supported: u32 },
    Newer { found: u64, supported: u32 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(err) => write!(f, "{err}"),
            Error::Json(err) => write!(f, "{err}"),
            Error::NotAnObject => f.write_str("the document is not a JSON object"),
            Error::Unversioned => f.write_str("the document has no schema_version"),
            Error::Older { found, supported } => {
                write!(f, "schema_version {found} is older than {supported}")
            }
            Error::Newer { found, supported } => {
                write!(f, "schema_version {found} is newer than {supported}")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(err) => Some(err),
            Error::Json(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        Error::Io(err)
    }
}

impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        Error::Json(err)
    }
}

pub struct Store<T> {
    path: PathBuf,
    version: u32,
    marker: PhantomData<fn() -> T>,
}

impl<T> Store<T>
where
    T: Serialize + DeserializeOwned + Default,
{
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            version: CURRENT_VERSION,
            marker: PhantomData,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<T, Error> {
        match fs::read_to_string(&self.path) {
            Ok(text) => self.parse(&text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
            Err(err) => Err(Error::Io(err)),
        }
    }

    pub fn save(&self, value: &T) -> Result<(), Error> {
        self.ensure_writable()?;
        let mut value = serde_json::to_value(value)?;
        let object = value.as_object_mut().ok_or(Error::NotAnObject)?;
        object.insert(VERSION_KEY.to_string(), Value::from(self.version));
        let text = serde_json::to_string_pretty(&value)?;
        crate::settings::write_atomically(&self.path, &text).map_err(Error::Io)
    }

    fn parse(&self, text: &str) -> Result<T, Error> {
        let mut value: Value = serde_json::from_str(text)?;
        let object = value.as_object_mut().ok_or(Error::NotAnObject)?;
        let found = match object.remove(VERSION_KEY) {
            Some(version) => version.as_u64().ok_or(Error::Unversioned)?,
            None => 0,
        };
        if found == 0 {
            return Err(Error::Unversioned);
        }
        if found > u64::from(self.version) {
            return Err(Error::Newer {
                found,
                supported: self.version,
            });
        }
        if found < u64::from(self.version) {
            return Err(Error::Older {
                found,
                supported: self.version,
            });
        }
        serde_json::from_value(value).map_err(Error::Json)
    }

    fn ensure_writable(&self) -> Result<(), Error> {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return Ok(());
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            return Ok(());
        };
        let Some(found) = value.get(VERSION_KEY).and_then(Value::as_u64) else {
            return Ok(());
        };
        if found > u64::from(self.version) {
            return Err(Error::Newer {
                found,
                supported: self.version,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
    struct Doc {
        name: String,
    }

    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "snapit-config-{name}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }

    #[test]
    fn saves_and_loads_with_a_version() {
        let path = scratch("round-trip");
        let store = Store::<Doc>::new(path.clone());
        store
            .save(&Doc {
                name: "alpha".into(),
            })
            .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"schema_version\": 1"), "{text}");
        assert_eq!(
            store.load().unwrap(),
            Doc {
                name: "alpha".into()
            }
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_unversioned_document_is_refused() {
        let path = scratch("unversioned");
        let store = Store::<Doc>::new(path.clone());
        for text in [
            r#"{"name":"alpha"}"#,
            r#"{"schema_version":0,"name":"alpha"}"#,
        ] {
            fs::write(&path, text).unwrap();
            assert!(
                matches!(store.load(), Err(Error::Unversioned)),
                "{text} is refused"
            );
        }
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_newer_document_is_refused_and_never_replaced() {
        let path = scratch("newer");
        let store = Store::<Doc>::new(path.clone());
        let original = r#"{"schema_version":9,"name":"future"}"#;
        fs::write(&path, original).unwrap();
        assert!(matches!(
            store.load(),
            Err(Error::Newer {
                found: 9,
                supported: 1
            })
        ));
        assert!(
            store.save(&Doc::default()).is_err(),
            "a newer document is not overwritten"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_non_object_document_is_refused() {
        let path = scratch("not-object");
        let store = Store::<Doc>::new(path.clone());
        fs::write(&path, r#"["alpha"]"#).unwrap();
        assert!(matches!(store.load(), Err(Error::NotAnObject)));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
