use super::*;
use crate::system::disabled::DISABLED_PATH;

// B14/Q9: disabled_present повторяет семантику stat (ошибка кроме ENOENT = присутствует);
// set/remove идемпотентны и создают пустую метку.
#[test]
fn b14_disabled_flag_create_remove_and_error_semantics() {
    let root = TmpDir::new("firc");
    assert!(!disabled_present(&root));

    remove_disabled(&root).expect("удаление отсутствующей метки — успех");
    assert!(!disabled_present(&root));

    set_disabled(&root).expect("создание метки");
    assert!(disabled_present(&root));
    assert_eq!(
        fs::metadata(root.join(DISABLED_PATH))
            .expect("метаданные метки")
            .len(),
        0
    );
    set_disabled(&root).expect("повторное создание идемпотентно");
    assert!(disabled_present(&root));

    remove_disabled(&root).expect("снятие метки");
    assert!(!disabled_present(&root));

    // Файл на месте каталога даёт ENOTDIR != ENOENT → метка считается установленной.
    let blocker = TmpDir::new("firc");
    fs::create_dir_all(blocker.join("opt/etc")).expect("opt/etc");
    fs::write(blocker.join("opt/etc/firc"), "not a dir").expect("blocker");
    assert!(disabled_present(&blocker));
}
