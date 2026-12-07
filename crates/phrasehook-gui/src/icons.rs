//! The sidebar's icons, traced from the design on a 20-point box and drawn in the row's colour.

use rune::Icon;

/// Three slider tracks with their handles.
pub static GENERAL: Icon = Icon {
    name: "phrasehook-general",
    view: 20.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" d="M1.57 3.91H7.73M11.19 3.91H17.34M11.19 2.11V5.64M1.57 9.99H6.06M9.52 9.99H17.34M6.06 8.26V11.72M1.57 16.15H9.52M12.98 16.15H17.34M12.98 14.35V17.88"/>"#,
};

/// A notepad: three binding rings over a sheet of lines.
pub static PHRASES: Icon = Icon {
    name: "phrasehook-phrases",
    view: 20.0,
    body: concat!(
        r#"<path fill="currentColor" fill-rule="evenodd" d="M4.5 3C3.4 3 2.5 3.9 2.5 5V16.75C2.5 17.85 3.4 18.75 4.5 18.75H14.5C15.6 18.75 16.5 17.85 16.5 16.75V5C16.5 3.9 15.6 3 14.5 3H4.5ZM4.5 16.75V5H14.5V16.75H4.5Z"/>"#,
        r#"<path fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" d="M5.94 1.25V4.75M9.53 1.25V4.75M12.99 1.25V4.75M5.94 8.25H11.19M5.94 11.75H12.99M5.94 15.25H10.43"/>"#,
    ),
};

/// A laboratory flask.
pub static LABS: Icon = Icon {
    name: "phrasehook-labs",
    view: 20.0,
    body: concat!(
        r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M11.25 1.25V6.5C11.25 6.79 11.32 7.08 11.46 7.34L16.29 16.16C16.58 16.7 16.57 17.36 16.26 17.89C15.94 18.42 15.37 18.75 14.75 18.75H4.25C3.63 18.75 3.06 18.42 2.74 17.89C2.43 17.36 2.42 16.7 2.71 16.16L7.54 7.34C7.68 7.08 7.75 6.79 7.75 6.5V1.25"/>"#,
        r#"<path fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" d="M4.65 12.63H14.35M6.44 1.25H12.56"/>"#,
    ),
};
