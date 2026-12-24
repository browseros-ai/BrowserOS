use super::*;
use crate::drive::Form;

#[test]
fn form_controls_need_a_get_form_and_an_ordinary_name() {
    for (role, how) in [
        ("checkbox", How::Check),
        ("radio", How::Click),
        ("option", How::Click),
        ("combobox", How::Select),
        ("button", How::Click),
        ("textbox", How::Submit),
    ] {
        let mut facts = ControlFacts {
            role: role.into(),
            name: "Filter".into(),
            ..Default::default()
        };
        let enter = how == How::Submit;
        assert!(!read_only(&facts, enter, how));
        for method in ["GET", "post"] {
            facts.form = Some(Form {
                method: method.into(),
                id: "filters".into(),
                action: "https://example.test/search".into(),
                is_submit: role == "button",
                submit_name: Some("Show".into()),
            });
            assert_eq!(read_only(&facts, enter, how), method == "GET");
        }
        facts.name = "Remove".into();
        if let Some(form) = &mut facts.form {
            form.method = "get".into();
        }
        assert!(!read_only(&facts, enter, how));
    }
}

#[test]
fn an_expensive_submitter_or_link_and_an_opaque_address_need_proof() {
    let mut facts = ControlFacts {
        role: "textbox".into(),
        name: "Address".into(),
        form: Some(Form {
            id: "checkout".into(),
            action: "https://example.test/checkout".into(),
            method: "get".into(),
            is_submit: false,
            submit_name: Some("Place order".into()),
        }),
        ..Default::default()
    };
    assert!(!read_only(&facts, true, How::Press));
    facts.form = None;
    facts.role = "link".into();
    facts.href = Some("mailto:shop@example.test".into());
    assert!(!read_only(&facts, false, How::Click));
    facts.href = Some("https://example.test".into());
    assert!(read_only(&facts, false, How::Click));
    facts.name = "Buy".into();
    assert!(!read_only(&facts, false, How::Click));
}

#[test]
fn tabs_summaries_and_disclosures_are_readable() {
    let mut facts = ControlFacts {
        role: "tab".into(),
        name: "Details".into(),
        ..Default::default()
    };
    assert!(read_only(&facts, false, How::Click));
    facts.role = "button".into();
    assert!(!read_only(&facts, false, How::Click));
    facts.summary = true;
    assert!(read_only(&facts, false, How::Click));
    facts.summary = false;
    facts.expanded = Some(false);
    assert!(read_only(&facts, false, How::Click));
}

#[test]
fn expanded_controls_inside_post_forms_still_need_proof() {
    let facts = ControlFacts {
        role: "button".into(),
        name: "Save".into(),
        expanded: Some(false),
        form: Some(Form {
            id: "save".into(),
            action: "https://example.test/save".into(),
            method: "post".into(),
            is_submit: true,
            submit_name: Some("Save".into()),
        }),
        ..Default::default()
    };
    assert!(!read_only(&facts, false, How::Click));
}
