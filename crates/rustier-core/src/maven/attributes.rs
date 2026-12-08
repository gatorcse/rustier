use crate::definitions::{Classifier, Extension, Type};

/// Maps a Maven dependency `<type>` / `<packaging>` to its artifact file extension.
#[must_use]
pub fn type_extension(ty: &Type) -> Extension {
    match ty.as_str() {
        "eclipse-plugin" | "maven-plugin" | "hk2-jar" | "orbit" | "scala-jar" | "jar"
        | "bundle" | "doc" | "src" | "test-jar" | "ejb" | "ejb-client" => Extension::jar(),
        _ => ty.as_extension(),
    }
}

/// Returns the default classifier implied by a Maven `<type>`, if any.
#[must_use]
pub fn type_default_classifier_opt(ty: &Type) -> Option<Classifier> {
    match ty.as_str() {
        "test-jar" => Some(Classifier::tests()),
        "javadoc" => Some(Classifier::javadoc()),
        "java-source" => Some(Classifier::sources()),
        "ejb-client" => Some(Classifier::new("client")),
        _ => None,
    }
}

/// Returns the default classifier implied by a Maven `<type>`, or `Classifier::empty()`.
#[must_use]
pub fn type_default_classifier(ty: &Type) -> Classifier {
    type_default_classifier_opt(ty).unwrap_or_else(Classifier::empty)
}

/// Maps a `(Classifier, Extension)` pair back to its default Maven [`Type`], if any.
#[must_use]
pub fn classifier_extension_default_type_opt(
    classifier: &Classifier,
    ext: &Extension,
) -> Option<Type> {
    if ext.as_str() != "jar" {
        return None;
    }
    match classifier.as_str() {
        "tests" => Some(Type::test_jar()),
        "javadoc" => Some(Type::doc()),
        "sources" => Some(Type::source()),
        _ => None,
    }
}
