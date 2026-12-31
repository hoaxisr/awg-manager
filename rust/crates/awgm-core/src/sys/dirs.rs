//! Создание каталогов с точными правами.

use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

/// Каталог и недостающие над ним. Созданным права ставятся явно: `mode` у `DirBuilder` режется umask.
/// Права существующих не меняются.
pub fn create(dir: &Path, mode: u32) -> io::Result<()> {
    let missing: Vec<&Path> = dir.ancestors().take_while(|p| !p.as_os_str().is_empty() && std::fs::symlink_metadata(p).is_err()).collect();
    std::fs::DirBuilder::new().recursive(true).mode(mode).create(dir)?;
    missing.into_iter().try_for_each(|p| std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)))
}
