//! Classes resolved once at load and pinned.

use magnus::{Error, ExceptionClass, RModule, Ruby, prelude::*, value::Opaque};
use matryona_machines::ruby::Class;

pub struct Classes {
    pub date: Class,
    pub formula: Class,
    pub error: Opaque<ExceptionClass>,
    pub no_text_layer: Opaque<ExceptionClass>,
    pub password_required: Opaque<ExceptionClass>,
    pub unsupported_document: Opaque<ExceptionClass>,
    pub limit_exceeded: Opaque<ExceptionClass>,
}

matryona_machines::registry! {
    static CLASSES: Classes = "imprimatur";
    pub fn classes;
}

pub fn resolve(ruby: &Ruby, imprimatur: RModule) -> Result<(), Error> {
    let exception = |name| -> Result<Opaque<ExceptionClass>, Error> {
        let class: ExceptionClass = imprimatur.const_get(name)?;
        ruby.gc_register_mark_object(class);
        Ok(class.into())
    };
    let classes = Classes {
        date: Class::pin(ruby, ruby.class_object().const_get("Date")?),
        formula: Class::resolve(ruby, imprimatur, "Formula")?,
        error: exception("Error")?,
        no_text_layer: exception("NoTextLayer")?,
        password_required: exception("PasswordRequired")?,
        unsupported_document: exception("UnsupportedDocument")?,
        limit_exceeded: exception("LimitExceeded")?,
    };
    CLASSES.set(ruby, classes).map(drop)
}
