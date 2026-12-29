use anyhow::{Context, Result};
use std::io::Write;
use std::path::Path;

/// 先写同目录的临时文件再改名，读的一方不会看到写了一半的内容。已有文件保留原权限。
pub(crate) fn write_atomic(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    let dir = path.parent().context("路径没有上级目录")?;
    std::fs::create_dir_all(dir).with_context(|| format!("无法创建目录 {}", dir.display()))?;
    let tmp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let write = || -> Result<()> {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(content.as_ref())?;
        if let Ok(meta) = std::fs::metadata(path) {
            file.set_permissions(meta.permissions())?;
        }
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    };
    write().inspect_err(|_| {
        // 失败时清掉临时文件，原错误照常返回
        let _ = std::fs::remove_file(&tmp);
    })
    .with_context(|| format!("无法写入 {}", path.display()))
}

pub(crate) fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("无法读取 {}", path.display()))
}

/// 文件不存在返回 None，其他错误照常报。
pub(crate) fn read_optional(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("无法读取 {}", path.display())),
    }
}
