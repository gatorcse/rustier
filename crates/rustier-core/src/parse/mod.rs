pub mod dependency;
pub mod scala;

pub use dependency::{
    parse_dependency, parse_dependency_params, parse_dependency_with_config,
    parse_java_or_scala_dependency_params, parse_java_or_scala_module, parse_module,
    parse_module_version,
};
pub use scala::{JavaOrScalaDependency, JavaOrScalaModule, scala_binary_version};
