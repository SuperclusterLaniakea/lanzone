//! 文件系统安全：路径归一化、SafeJoin、归档、同名不覆盖与 SHA-256。

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("非法路径: {0}")]
    UnsafePath(String),
}

pub type Result<T> = std::result::Result<T, Error>;

pub struct LocalFile {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
}

/// 清理路径片段，防止路径穿越与非法字符。
pub fn sanitize_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0') {
            out.push('_');
        } else if ch.is_control() {
            continue;
        } else {
            out.push(ch);
        }
    }
    let trimmed = out.trim().trim_matches('.');
    if trimmed.is_empty() {
        "unnamed".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 将相对路径安全拼接到 root 下，拒绝绝对路径与任何 `..` 逃逸。
pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() || rel.starts_with('/') || rel.starts_with('\\') {
        return Err(Error::UnsafePath(rel.to_string()));
    }
    let mut joined = root.to_path_buf();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(part) => joined.push(sanitize_component(&part.to_string_lossy())),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::UnsafePath(rel.to_string()));
            }
        }
    }
    // 规范化比较：Windows 上 canonicalize 会加 \\?\ 前缀，两侧统一去除后再比较。
    let canonical_root = std::fs::canonicalize(root)
        .map(|p| strip_verbatim(&p))
        .unwrap_or_else(|_| strip_verbatim(root));
    let canonical_joined = if joined.exists() {
        std::fs::canonicalize(&joined)
            .map(|p| strip_verbatim(&p))
            .unwrap_or_else(|_| strip_verbatim(&joined))
    } else {
        let mut ancestor = joined.parent();
        let mut tail = Vec::new();
        while let Some(p) = ancestor {
            if p.exists() {
                break;
            }
            if let Some(name) = p.file_name() {
                tail.push(name.to_os_string());
            }
            ancestor = p.parent();
        }
        match ancestor {
            Some(p) => {
                let mut out = std::fs::canonicalize(p)
                    .map(|c| strip_verbatim(&c))
                    .unwrap_or_else(|_| strip_verbatim(p));
                for part in tail.iter().rev() {
                    out.push(part);
                }
                out
            }
            None => strip_verbatim(&joined),
        }
    };
    if !canonical_joined.starts_with(&canonical_root) {
        return Err(Error::UnsafePath(rel.to_string()));
    }
    Ok(joined)
}

/// 默认归档路径：root/对端昵称/yyyy-MM-dd/相对路径，同名自动加 (1) 不覆盖。
/// 默认接收路径：`root/<对方昵称>/<文件相对路径>`，同名文件自动编号。
/// 所有发来的文件、图片、视频统一按对方用户名归类，不额外套日期子目录。
pub fn archive_path(root: &Path, peer_nick: &str, rel: &str) -> Result<PathBuf> {
    let base = root.join(sanitize_component(peer_nick));
    let target = safe_join(&base, rel)?;
    if !target.exists() {
        return Ok(target);
    }
    let stem = target
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".into());
    let ext = target.extension().map(|s| s.to_string_lossy().to_string());
    let parent = target.parent().unwrap_or(&base);
    for i in 1..10_000 {
        let name = match &ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(Error::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "同名文件过多",
    )))
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// 递归收集文件或文件夹，返回相对路径列表。
pub fn collect_path(path: &Path) -> Result<Vec<LocalFile>> {
    if !path.exists() {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("路径不存在: {}", path.display()),
        )));
    }
    let base = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or_else(|| Path::new("."))
    };
    let mut out = Vec::new();
    collect_recursive(path, base, &mut out)?;
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

fn collect_recursive(path: &Path, base: &Path, out: &mut Vec<LocalFile>) -> Result<()> {
    if path.is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            collect_recursive(&entry.path(), base, out)?;
        }
    } else if path.is_file() {
        let rel = path
            .strip_prefix(base)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let size = std::fs::metadata(path)?.len();
        out.push(LocalFile {
            rel_path: rel,
            abs_path: path.to_path_buf(),
            size,
            sha256: sha256_file(path)?,
        });
    }
    Ok(())
}

/// 共享路径归一化：去掉 `.` 与 `..`，保留盘符/根前缀，用于共享范围校验。
pub fn normalize_shared_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 判断 path 是否位于已发布共享根目录之内（含根目录本身）。
/// 使用逐组件不区分大小写比较，兼容 Windows 盘符与目录大小写差异。
pub fn path_within_roots(roots: &[crate::protocol::SharedItem], path: &Path) -> bool {
    let target = normalize_shared_path(path);
    let target_comps: Vec<String> = target
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect();
    if target_comps.is_empty() {
        return false;
    }
    roots.iter().any(|root| {
        let base = normalize_shared_path(Path::new(&root.path));
        let base_comps: Vec<String> = base
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        !base_comps.is_empty()
            && target_comps.len() >= base_comps.len()
            && target_comps[..base_comps.len()] == base_comps[..]
    })
}

/// 共享项分类（桌面端与目录浏览共用）。
pub fn share_category(path: &Path) -> String {
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" => "图片",
        "mp4" | "mkv" | "avi" | "mov" | "webm" => "视频",
        "mp3" | "wav" | "flac" | "ogg" | "m4a" => "音频",
        "zip" | "rar" | "7z" | "tar" | "gz" => "压缩包",
        "exe" | "msi" | "apk" | "deb" | "rpm" => "安装包",
        "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "pdf" | "txt" | "md" => "文档",
        _ => "其他",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_join_rejects_traversal() {
        let root = std::env::temp_dir().join("lanzone-safe-test");
        assert!(safe_join(&root, "../escape.txt").is_err());
        assert!(safe_join(&root, "/etc/passwd").is_err());
        assert!(safe_join(&root, "sub/../../x.txt").is_err());
        assert_eq!(safe_join(&root, "sub/a.txt").unwrap(), root.join("sub").join("a.txt"));
    }

    #[test]
    fn archive_no_overwrite() {
        let root = std::env::temp_dir().join(format!("lanzone-archive-{}", lanzone_crypto::random_bytes::<4>().iter().map(|b| format!("{b:02x}")).collect::<String>()));
        let p1 = archive_path(&root, "Bob", "a.txt").unwrap();
        assert_eq!(p1, root.join("Bob").join("a.txt"));
        std::fs::create_dir_all(p1.parent().unwrap()).unwrap();
        std::fs::write(&p1, b"1").unwrap();
        let p2 = archive_path(&root, "Bob", "a.txt").unwrap();
        assert_eq!(p2, root.join("Bob").join("a (1).txt"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn shared_path_scope_checks() {
        let roots = vec![crate::protocol::SharedItem {
            name: "share".into(),
            path: r"D:\SharedDocs".into(),
            size: 0,
            category: "文件夹".into(),
        }];
        assert!(path_within_roots(&roots, Path::new(r"D:\SharedDocs")));
        assert!(path_within_roots(&roots, Path::new(r"d:\shareddocs\sub\a.txt")));
        assert!(path_within_roots(&roots, Path::new(r"D:\SharedDocs\..\SharedDocs\a.txt")));
        assert!(!path_within_roots(&roots, Path::new(r"D:\Windows\win.ini")));
        assert!(!path_within_roots(&roots, Path::new(r"D:\SharedDocs2\a.txt")));
    }
}
