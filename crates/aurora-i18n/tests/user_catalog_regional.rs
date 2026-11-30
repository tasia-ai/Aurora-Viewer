use aurora_i18n::{install_user_catalog, language, select_with, text_in, tr_in};

#[test]
fn an_en_au_user_catalog_is_recorded_but_english_only_never_selects_it() {
    let source = "language-name = Custom Australian English\n\
                  common-apply = Custom apply\n";

    let installed = install_user_catalog("en-AU", source).expect("a readable file installs");
    assert_eq!(installed.code, "en-AU");

    select_with("en", true, None);
    assert_eq!(language(), "en");
    assert_eq!(text_in("en-AU", "common-apply"), "Apply", "bundled Australian English stays");
    assert_eq!(
        tr_in!("en-AU", "landmark-star-in-favorites", name = "Home"),
        "In Favourites: Home\nClick to edit it"
    );
}
