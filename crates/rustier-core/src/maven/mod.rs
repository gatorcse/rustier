pub mod attributes;
pub mod entities;
pub mod pom;
pub mod repository;
pub mod xml;

pub use attributes::{
    classifier_extension_default_type_opt, type_default_classifier, type_default_classifier_opt,
    type_extension,
};
pub use entities::{map_html_entity, preprocess_xml};
pub use pom::{
    add_optional_dependencies_in_config, default_configurations, guess_snapshot_version,
    is_snapshot, maven_versioning, parse_dependency, parse_pom, parse_profile, parse_project,
    parse_property, parse_raw_pom, parse_snapshot_versioning, parse_snapshot_versioning_node,
    parse_versions, parse_versions_node, post_process_project, to_base_version,
};
pub use repository::{MAVEN_CENTRAL_URL, MavenRepository, list_web_page_elements};
pub use xml::{XmlNode, parse_date_time, parse_xml};
