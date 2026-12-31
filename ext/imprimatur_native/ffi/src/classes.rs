//! Classes resolved once at load and pinned.

use magnus::{Error, ExceptionClass, RModule, Ruby, prelude::*};
use matryona_machines::ruby::Class;

pub struct Classes {
    pub date: Class,
    pub formula: Class,
    pub error: Class,
    pub no_text_layer: Class,
    pub password_required: Class,
    pub unsupported_document: Class,
    pub limit_exceeded: Class,
}

matryona_machines::registry! {
    static CLASSES: Classes = "imprimatur";
    pub fn classes;
}

pub fn resolve(ruby: &Ruby, imprimatur: RModule) -> Result<(), Error> {
    let class = |name| Class::resolve(ruby, imprimatur, name);
    let classes = Classes {
        date: Class::pin(ruby, ruby.class_object().const_get("Date")?),
        formula: class("Formula")?,
        error: class("Error")?,
        no_text_layer: class("NoTextLayer")?,
        password_required: class("PasswordRequired")?,
        unsupported_document: class("UnsupportedDocument")?,
        limit_exceeded: class("LimitExceeded")?,
    };
    CLASSES.set(ruby, classes).map(drop)
}

pub fn exception(ruby: &Ruby, class: Class) -> ExceptionClass {
    ExceptionClass::from_value(class.get(ruby).as_value())
        .unwrap_or_else(|| ruby.exception_standard_error())
}
