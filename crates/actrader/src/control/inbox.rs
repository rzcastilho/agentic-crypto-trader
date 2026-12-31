//! CLI request inbox: read, write and answer files under `<id>.control/` (0600, temp name + rename).
//!
//! Protocol (contracts/cli.md "Request inbox", research R12):
//!
//! 1. The CLI writes `<request_id>.json` through a temporary name and a rename, so a reader never
//!    sees a partial file ([`write_request`]).
//! 2. The Instance lists pending requests in file-name order, which is UUID v7 and so time order
//!    ([`read_pending`]), and hands them to the control desk.
//! 3. The Instance writes `<request_id>.answer.json` FIRST ([`write_answer`]) and only then removes
//!    the request ([`remove_request`]). A crash between the two leaves both files; on restart or
//!    on the next poll the request is read again, and the desk answers a repeated `request_id`
//!    from its remembered outcome without acting twice (research R12), rewriting the same answer.
//! 4. The CLI reads the answer ([`read_answer`]) and removes it ([`remove_answer`]).
//!
//! Nothing here panics on a bad file: a file that cannot be read, parsed or validated becomes a
//! [`Pending::Rejected`] item that carries the request id from the file name, when it has one, so
//! the desk can answer it with a refusal.

use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::request::{ControlAnswer, ControlRequest, RequestError};
use crate::paths;

/// Suffix of a request file name (`<request_id>.json`).
const REQUEST_SUFFIX: &str = ".json";
/// Suffix of an answer file name (`<request_id>.answer.json`).
const ANSWER_SUFFIX: &str = ".answer.json";
/// A request is a few hundred bytes; anything larger is not read.
const MAX_REQUEST_BYTES: u64 = 64 * 1024;

/// One item of the inbox, in the order the Operator wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    /// A request that parsed and passed [`ControlRequest::validate`].
    Request(ControlRequest),
    /// A file that is not an acceptable request. `request_id` is the id from the file name when
    /// it is a UUID, so the desk can answer it; `file` is the file, for [`discard`].
    Rejected {
        request_id: Option<Uuid>,
        file: PathBuf,
        error: RequestError,
    },
}

impl Pending {
    /// The request id: the request's own, or the one from the file name of a rejected file.
    pub fn request_id(&self) -> Option<Uuid> {
        match self {
            Self::Request(request) => Some(request.request_id),
            Self::Rejected { request_id, .. } => *request_id,
        }
    }
}

/// The path of a request file.
pub fn request_path(dir: &Path, request_id: Uuid) -> PathBuf {
    dir.join(format!("{}{REQUEST_SUFFIX}", request_id.hyphenated()))
}

/// The path of an answer file.
pub fn answer_path(dir: &Path, request_id: Uuid) -> PathBuf {
    dir.join(format!("{}{ANSWER_SUFFIX}", request_id.hyphenated()))
}

/// CLI side: write `<request_id>.json` (temporary name, then rename; file 0600, `dir` created
/// 0700 if missing). The request is written as given; the Instance validates it.
pub fn write_request(dir: &Path, request: &ControlRequest) -> io::Result<PathBuf> {
    paths::create_private_dir_all(dir)?;
    let path = request_path(dir, request.request_id);
    write_json(&path, request)?;
    Ok(path)
}

/// Instance side: every request waiting in `dir`, in file-name (UUID v7) order. Answers and
/// temporary files are skipped. A missing directory is an empty inbox. Never panics.
pub fn read_pending(dir: &Path) -> Vec<Pending> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_request_name(name))
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| read_one(&dir.join(&name), &name))
        .collect()
}

/// Whether `name` is a request file: `*.json`, not an answer, not a temporary (`.<name>.tmp`).
fn is_request_name(name: &str) -> bool {
    name.ends_with(REQUEST_SUFFIX) && !name.ends_with(ANSWER_SUFFIX) && !name.starts_with('.')
}

fn read_one(path: &Path, name: &str) -> Pending {
    let stem = name.strip_suffix(REQUEST_SUFFIX).unwrap_or(name);
    // Only the canonical lower-case hyphenated form names a request.
    let named_id = Uuid::try_parse(stem)
        .ok()
        .filter(|id| id.hyphenated().to_string() == stem);
    let rejected = |field: &'static str, message: String| Pending::Rejected {
        request_id: named_id,
        file: path.to_path_buf(),
        error: RequestError { field, message },
    };
    let text = match read_bounded(path) {
        Ok(text) => text,
        Err(e) => return rejected("request", format!("cannot be read: {e}")),
    };
    match ControlRequest::from_json(&text) {
        Ok(request) if named_id != Some(request.request_id) => {
            rejected("request_id", "must be the request file name".to_owned())
        }
        Ok(request) => Pending::Request(request),
        Err(error) => Pending::Rejected {
            request_id: named_id,
            file: path.to_path_buf(),
            error,
        },
    }
}

fn read_bounded(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    File::open(path)?
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > MAX_REQUEST_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("larger than {MAX_REQUEST_BYTES} bytes"),
        ));
    }
    Ok(text)
}

/// Instance side: write `<request_id>.answer.json` (atomic, 0600). Call this BEFORE
/// [`remove_request`]; see the module docs for the crash window between the two.
pub fn write_answer(dir: &Path, answer: &ControlAnswer) -> io::Result<PathBuf> {
    paths::create_private_dir_all(dir)?;
    let path = answer_path(dir, answer.request_id);
    write_json(&path, answer)?;
    Ok(path)
}

/// Instance side: delete the request file once its answer is on disk. A request that is already
/// gone is fine.
pub fn remove_request(dir: &Path, request_id: Uuid) -> io::Result<()> {
    remove_if_present(&request_path(dir, request_id))
}

/// Instance side: delete a rejected file that has no usable request id (see [`Pending::Rejected`]).
pub fn discard(file: &Path) -> io::Result<()> {
    remove_if_present(file)
}

/// CLI side: the answer for `request_id`, or `None` while the Instance has not written it. A
/// file that cannot be parsed is an `InvalidData` error.
pub fn read_answer(dir: &Path, request_id: Uuid) -> io::Result<Option<ControlAnswer>> {
    let bytes = match std::fs::read(answer_path(dir, request_id)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// CLI side: delete the answer after reading it. An answer that is already gone is fine.
pub fn remove_answer(dir: &Path, request_id: Uuid) -> io::Result<()> {
    remove_if_present(&answer_path(dir, request_id))
}

fn write_json<T: serde::Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    bytes.push(b'\n');
    paths::write_private_file_atomic(path, &bytes)
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_names_exclude_answers_and_temporaries() {
        assert!(is_request_name("0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.json"));
        assert!(!is_request_name(
            "0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.answer.json"
        ));
        assert!(!is_request_name(
            ".0193f2a4-7c1e-7b52-9a3d-5e8f1c2b4d6a.json.tmp"
        ));
        assert!(!is_request_name("notes.txt"));
    }

    #[test]
    fn a_missing_directory_is_an_empty_inbox() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(read_pending(&tmp.path().join("absent")).is_empty());
    }
}
