use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

/// Unified resource identifier across all Semantic VFS providers
/// (e.g. `file:///home/user`, `state://panes`, `git://repo/status`, `mail://inbox`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Uri {
    pub scheme: String,
    pub authority: String,
    pub path: String,
    pub fragment: Option<String>,
}

impl Uri {
    pub fn new(
        scheme: impl Into<String>,
        authority: impl Into<String>,
        path: impl Into<String>,
    ) -> Self {
        Self {
            scheme: scheme.into(),
            authority: authority.into(),
            path: normalize_path(&path.into()),
            fragment: None,
        }
    }

    pub fn file(path: impl AsRef<Path>) -> Self {
        let p = path.as_ref().to_string_lossy().to_string();
        Self::new("file", "", p)
    }

    pub fn state(path: impl Into<String>) -> Self {
        let raw = path.into();
        let trimmed = raw.trim_start_matches('/');
        Self {
            scheme: "state".to_string(),
            authority: String::new(),
            path: format!("/{trimmed}"),
            fragment: None,
        }
    }

    pub fn parse(input: &str) -> Result<Self, String> {
        let (base, fragment) = match input.split_once('#') {
            Some((b, f)) => (b, Some(f.to_string())),
            None => (input, None),
        };

        let Some((scheme, rest)) = base.split_once("://") else {
            return Err(format!("invalid URI (missing '://'): {input}"));
        };
        if scheme.is_empty() {
            return Err(format!("invalid URI (empty scheme): {input}"));
        }

        let (authority, path) = if scheme == "file" {
            ("", normalize_path(rest))
        } else if let Some((auth, p)) = rest.split_once('/') {
            (auth, normalize_path(&format!("/{p}")))
        } else {
            ("", normalize_path(&format!("/{rest}")))
        };

        Ok(Self {
            scheme: scheme.to_string(),
            authority: authority.to_string(),
            path,
            fragment,
        })
    }

    pub fn with_fragment(mut self, fragment: impl Into<String>) -> Self {
        self.fragment = Some(fragment.into());
        self
    }

    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn as_file_path(&self) -> Option<PathBuf> {
        if self.scheme == "file" {
            Some(PathBuf::from(&self.path))
        } else {
            None
        }
    }

    pub fn parent(&self) -> Option<Self> {
        if self.path == "/" || self.path.is_empty() {
            return None;
        }
        let trimmed = self.path.trim_end_matches('/');
        let parent_path = match trimmed.rfind('/') {
            Some(0) => "/".to_string(),
            Some(idx) => trimmed[..idx].to_string(),
            None => "/".to_string(),
        };
        Some(Self {
            scheme: self.scheme.clone(),
            authority: self.authority.clone(),
            path: parent_path,
            fragment: None,
        })
    }

    pub fn join(&self, segment: &str) -> Self {
        let seg = segment.trim_matches('/');
        let joined = if self.path == "/" || self.path.is_empty() {
            format!("/{seg}")
        } else {
            format!("{}/{}", self.path.trim_end_matches('/'), seg)
        };
        Self {
            scheme: self.scheme.clone(),
            authority: self.authority.clone(),
            path: normalize_path(&joined),
            fragment: None,
        }
    }

    pub fn file_name(&self) -> Option<&str> {
        let trimmed = self.path.trim_end_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        trimmed.rsplit('/').next().filter(|s| !s.is_empty())
    }

    pub fn extension(&self) -> Option<&str> {
        let name = self.file_name()?;
        let (_, ext) = name.rsplit_once('.')?;
        if ext.is_empty() {
            None
        } else {
            Some(ext)
        }
    }
}

fn normalize_path(path: &str) -> String {
    if path.is_empty() {
        return "/".to_string();
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    }
}

impl fmt::Display for Uri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.authority.is_empty() {
            write!(f, "{}://{}", self.scheme, self.path)?;
        } else {
            write!(f, "{}://{}{}", self.scheme, self.authority, self.path)?;
        }
        if let Some(frag) = &self.fragment {
            write!(f, "#{frag}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_parse_join_parent() {
        let u = Uri::file("/home/meowking/org/glyphst");
        assert_eq!(u.to_string(), "file:///home/meowking/org/glyphst");
        assert_eq!(u.file_name(), Some("glyphst"));
        let child = u.join("glyphst-files").join("Cargo.toml");
        assert_eq!(child.extension(), Some("toml"));
        assert_eq!(child.parent().unwrap(), u.join("glyphst-files"));

        let st = Uri::parse("state://panes").unwrap();
        assert_eq!(st.scheme(), "state");
        assert_eq!(st.path(), "/panes");
    }
}
