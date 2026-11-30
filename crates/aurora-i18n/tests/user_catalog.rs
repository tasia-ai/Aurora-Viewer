//! The user-catalog API, retained for upstream catalogue maintenance. Tasia
//! never selects it: its own test binary keeps installation isolated from
//! the bundled-catalog tests.

use aurora_i18n::{
    Localized, UserCatalog, UserCatalogError, install_user_catalog, language, select, select_with, text, text_in, tr, user_catalog_code,
    user_catalog_installed, user_catalog_selected,
};

#[test]
fn the_file_name_gives_the_language() {
    assert_eq!(user_catalog_code("de").as_deref(), Some("de"));
    assert_eq!(user_catalog_code("pt-BR").as_deref(), Some("pt-BR"));
    assert_eq!(user_catalog_code("pt_BR").as_deref(), Some("pt-BR"));
    assert_eq!(user_catalog_code("fil").as_deref(), Some("fil"));
    // "my-test" would be one: Burmese in a script called Test
    for name in ["", "my-translation", "custom", "und", "d3", "de-!!", "aurora de"] {
        assert_eq!(user_catalog_code(name), None, "{name:?}");
    }
}

#[test]
fn a_user_catalog_is_installed_but_tasia_always_selects_english() {
    static LABELS: Localized<&str> = Localized::new();
    // nothing readable: not installed, and another file can come after it
    assert_eq!(install_user_catalog("de", "# only a comment\n"), Err(UserCatalogError::Empty));
    assert!(!user_catalog_installed());

    let source = "\u{feff}language-name = Deutsch\n\
                  language-system = Systemsprache\n\
                  greeting = Hallo { $name }\n";
    let installed = install_user_catalog("de", source).expect("a readable file installs");
    assert_eq!(
        installed,
        UserCatalog {
            code: "de",
            named: true,
            messages: 3,
            errors: 0,
        }
    );
    assert!(user_catalog_installed());
    assert_eq!(
        install_user_catalog("es", "language-name = Español"),
        Err(UserCatalogError::AlreadyInstalled),
        "once per process: a new file applies at the next launch"
    );

    let english = LABELS.get(|| text("language-system"));
    for (preference, override_code, use_user) in [("fr", None, true), ("fr", Some("ja"), true), ("de", None, false)] {
        select_with(preference, use_user, override_code);
        assert!(!user_catalog_selected());
        assert_eq!(language(), "en");
        assert_eq!(text("language-system"), "System language");
        assert_eq!(tr!("greeting", name = "Zoé"), "greeting", "missing in the English catalog");
        assert!(std::ptr::eq(english, LABELS.get(|| "rebuilt")));
    }

    // explicit catalog helpers stay available for upstream maintenance.
    assert_eq!(text_in("de", "language-system"), "Systemsprache");
    assert_eq!(text_in("en", "language-system"), "System language");
    select("en", None);
}
