use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde::de::{EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor};
use serde::{Deserialize, Deserializer};

/// Read and validate the site domain from `site.yaml` under `root`.
pub fn site_domain(root: impl AsRef<Path>) -> Result<String, String> {
    let file = root.as_ref().join("site.yaml");
    let data = fs::read(&file).map_err(|error| {
        let reason = match error.kind() {
            std::io::ErrorKind::NotFound => "no such file or directory".to_owned(),
            std::io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
            _ => error.to_string(),
        };
        format!("read site config: open {}: {reason}", file.display())
    })?;

    let first_document = first_document_bytes(&data);
    let parse_data = ignore_quoted_merge_keys(&data);
    let mut validation = serde_yaml::Deserializer::from_slice(&parse_data);
    if let Some(document) = validation.next() {
        ConfigValidation::deserialize(document).map_err(|error| {
            format!(
                "parse {}: {}",
                file.display(),
                yaml_error_with_source(&error, first_document)
            )
        })?;
    }

    let mut documents = serde_yaml::Deserializer::from_slice(&parse_data);
    let config: Option<CollectedConfig> = match documents.next() {
        Some(document) => Option::deserialize(document).map_err(|error| {
            format!(
                "parse {}: {}",
                file.display(),
                yaml_error_with_source(&error, first_document)
            )
        })?,
        None => None,
    };
    let domain = config
        .and_then(|config| config.resolved_domain())
        .unwrap_or_default();

    if domain.is_empty() || domain.len() > 253 || !valid_domain(&domain) {
        return Err(format!(
            "{}: invalid domain {}",
            file.display(),
            go_quote(&domain)
        ));
    }
    Ok(domain)
}

struct CollectedConfig {
    domain: Option<String>,
    merged: Option<MergeSources>,
}

impl CollectedConfig {
    fn resolved_domain(&self) -> Option<String> {
        self.domain.clone().or_else(|| {
            self.merged
                .as_ref()
                .and_then(|sources| sources.0.iter().find_map(CollectedConfig::resolved_domain))
        })
    }
}

impl<'de> Deserialize<'de> for CollectedConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(CollectedConfigVisitor)
    }
}

struct CollectedConfigVisitor;

struct ConfigValidation;

impl<'de> Deserialize<'de> for ConfigValidation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(ConfigValidationVisitor)
    }
}

struct ConfigValidationVisitor;

impl<'de> Visitor<'de> for ConfigValidationVisitor {
    type Value = ConfigValidation;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a site config mapping")
    }

    fn visit_map<M>(self, map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        validate_config_map(map).map(|()| ConfigValidation)
    }

    fn visit_seq<S>(self, mut sequence: S) -> Result<Self::Value, S::Error>
    where
        S: SeqAccess<'de>,
    {
        while sequence.next_element::<CheckedValue>()?.is_some() {}
        Ok(ConfigValidation)
    }

    fn visit_enum<A>(self, data: A) -> Result<Self::Value, A::Error>
    where
        A: EnumAccess<'de>,
    {
        let (_tag, contents) = data.variant::<String>()?;
        contents.newtype_variant::<ConfigValidation>()
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
        Ok(ConfigValidation)
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
        Ok(ConfigValidation)
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
        Ok(ConfigValidation)
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
        Ok(ConfigValidation)
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
        Ok(ConfigValidation)
    }

    fn visit_borrowed_str<E>(self, _value: &'de str) -> Result<Self::Value, E> {
        Ok(ConfigValidation)
    }

    fn visit_string<E>(self, _value: String) -> Result<Self::Value, E> {
        Ok(ConfigValidation)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(ConfigValidation)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(ConfigValidation)
    }
}

fn validate_config_map<'de, M>(mut map: M) -> Result<(), M::Error>
where
    M: MapAccess<'de>,
{
    let mut keys = HashSet::new();
    while let Some(key) = map.next_key::<GoString>()? {
        let key = key.0;
        if !keys.insert(key.clone()) {
            return Err(serde::de::Error::custom(format!(
                "duplicate mapping key {}",
                go_quote(&key)
            )));
        }
        match key.as_str() {
            "domain" => {
                map.next_value::<CheckedValue>()?;
            }
            "<<" => {
                map.next_value::<MergeValidation>()?;
            }
            _ => {
                map.next_value::<SkipValue>()?;
            }
        }
    }
    Ok(())
}

struct CheckedValue;

impl<'de> Deserialize<'de> for CheckedValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(CheckedValueVisitor)
    }
}

struct CheckedValueVisitor;

impl<'de> Visitor<'de> for CheckedValueVisitor {
    type Value = CheckedValue;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("any YAML value")
    }

    fn visit_seq<S>(self, mut sequence: S) -> Result<Self::Value, S::Error>
    where
        S: SeqAccess<'de>,
    {
        while sequence.next_element::<CheckedValue>()?.is_some() {}
        Ok(CheckedValue)
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        let mut keys = HashSet::new();
        while let Some(key) = map.next_key::<GoString>()? {
            let key = key.0;
            if !keys.insert(key.clone()) {
                return Err(serde::de::Error::custom(format!(
                    "duplicate mapping key {}",
                    go_quote(&key)
                )));
            }
            map.next_value::<CheckedValue>()?;
        }
        Ok(CheckedValue)
    }

    fn visit_enum<A>(self, data: A) -> Result<Self::Value, A::Error>
    where
        A: EnumAccess<'de>,
    {
        let (_tag, contents) = data.variant::<String>()?;
        contents.newtype_variant::<CheckedValue>()
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
        Ok(CheckedValue)
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
        Ok(CheckedValue)
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
        Ok(CheckedValue)
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
        Ok(CheckedValue)
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
        Ok(CheckedValue)
    }

    fn visit_borrowed_str<E>(self, _value: &'de str) -> Result<Self::Value, E> {
        Ok(CheckedValue)
    }

    fn visit_string<E>(self, _value: String) -> Result<Self::Value, E> {
        Ok(CheckedValue)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(CheckedValue)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(CheckedValue)
    }
}

struct MergeValidation;

impl<'de> Deserialize<'de> for MergeValidation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(MergeValidationVisitor)
    }
}

struct MergeValidationVisitor;

impl<'de> Visitor<'de> for MergeValidationVisitor {
    type Value = MergeValidation;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a map or sequence of maps for YAML merge")
    }

    fn visit_map<M>(self, map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        validate_config_map(map).map(|()| MergeValidation)
    }

    fn visit_seq<S>(self, mut sequence: S) -> Result<Self::Value, S::Error>
    where
        S: SeqAccess<'de>,
    {
        while sequence.next_element::<MergeSourceValidation>()?.is_some() {}
        Ok(MergeValidation)
    }

    fn visit_enum<A>(self, data: A) -> Result<Self::Value, A::Error>
    where
        A: EnumAccess<'de>,
    {
        let (_tag, contents) = data.variant::<String>()?;
        contents.newtype_variant::<MergeValidation>()
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
        Ok(MergeValidation)
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
        Ok(MergeValidation)
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
        Ok(MergeValidation)
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
        Ok(MergeValidation)
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
        Ok(MergeValidation)
    }

    fn visit_borrowed_str<E>(self, _value: &'de str) -> Result<Self::Value, E> {
        Ok(MergeValidation)
    }

    fn visit_string<E>(self, _value: String) -> Result<Self::Value, E> {
        Ok(MergeValidation)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(MergeValidation)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(MergeValidation)
    }
}

struct MergeSourceValidation;

impl<'de> Deserialize<'de> for MergeSourceValidation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(MergeSourceValidationVisitor)
    }
}

struct MergeSourceValidationVisitor;

impl<'de> Visitor<'de> for MergeSourceValidationVisitor {
    type Value = MergeSourceValidation;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a map in a YAML merge")
    }

    fn visit_map<M>(self, map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        validate_config_map(map).map(|()| MergeSourceValidation)
    }

    fn visit_seq<S>(self, mut sequence: S) -> Result<Self::Value, S::Error>
    where
        S: SeqAccess<'de>,
    {
        while sequence.next_element::<CheckedValue>()?.is_some() {}
        Ok(MergeSourceValidation)
    }

    fn visit_enum<A>(self, data: A) -> Result<Self::Value, A::Error>
    where
        A: EnumAccess<'de>,
    {
        let (_tag, contents) = data.variant::<String>()?;
        contents.newtype_variant::<MergeSourceValidation>()
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
        Ok(MergeSourceValidation)
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
        Ok(MergeSourceValidation)
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
        Ok(MergeSourceValidation)
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
        Ok(MergeSourceValidation)
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
        Ok(MergeSourceValidation)
    }

    fn visit_borrowed_str<E>(self, _value: &'de str) -> Result<Self::Value, E> {
        Ok(MergeSourceValidation)
    }

    fn visit_string<E>(self, _value: String) -> Result<Self::Value, E> {
        Ok(MergeSourceValidation)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(MergeSourceValidation)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(MergeSourceValidation)
    }
}

pub(crate) struct SkipValue;

impl<'de> Deserialize<'de> for SkipValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(SkipValueVisitor)
    }
}

struct SkipValueVisitor;

impl<'de> Visitor<'de> for SkipValueVisitor {
    type Value = SkipValue;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("any YAML value")
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E> {
        Ok(SkipValue)
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E> {
        Ok(SkipValue)
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E> {
        Ok(SkipValue)
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E> {
        Ok(SkipValue)
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E> {
        Ok(SkipValue)
    }

    fn visit_borrowed_str<E>(self, _value: &'de str) -> Result<Self::Value, E> {
        Ok(SkipValue)
    }

    fn visit_string<E>(self, _value: String) -> Result<Self::Value, E> {
        Ok(SkipValue)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(SkipValue)
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(SkipValue)
    }

    fn visit_seq<S>(self, mut sequence: S) -> Result<Self::Value, S::Error>
    where
        S: SeqAccess<'de>,
    {
        while sequence.next_element::<SkipValue>()?.is_some() {}
        Ok(SkipValue)
    }

    fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        while map.next_entry::<SkipValue, SkipValue>()?.is_some() {}
        Ok(SkipValue)
    }

    fn visit_enum<A>(self, data: A) -> Result<Self::Value, A::Error>
    where
        A: EnumAccess<'de>,
    {
        let (_tag, contents) = data.variant::<String>()?;
        contents.newtype_variant::<SkipValue>()?;
        Ok(SkipValue)
    }
}

impl<'de> Visitor<'de> for CollectedConfigVisitor {
    type Value = CollectedConfig;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a site config mapping")
    }

    fn visit_map<M>(self, map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        collect_config_map(map)
    }
}

fn collect_config_map<'de, M>(mut map: M) -> Result<CollectedConfig, M::Error>
where
    M: MapAccess<'de>,
{
    let mut keys = HashSet::new();
    let mut config = CollectedConfig {
        domain: None,
        merged: None,
    };
    while let Some(key) = map.next_key::<GoString>()? {
        let key = key.0;
        if !keys.insert(key.clone()) {
            return Err(serde::de::Error::custom(format!(
                "duplicate mapping key {}",
                go_quote(&key)
            )));
        }
        match key.as_str() {
            "domain" => {
                let value = map.next_value::<Option<GoString>>()?;
                config.domain = Some(value.map(|value| value.0).unwrap_or_default());
            }
            "<<" => config.merged = Some(map.next_value::<MergeSources>()?),
            _ => {
                map.next_value::<SkipValue>()?;
            }
        }
    }
    Ok(config)
}

struct MergeSources(Vec<CollectedConfig>);

impl<'de> Deserialize<'de> for MergeSources {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(MergeSourcesVisitor)
    }
}

struct MergeSourcesVisitor;

struct MergeSource(CollectedConfig);

impl<'de> Deserialize<'de> for MergeSource {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(MergeSourceVisitor)
    }
}

struct MergeSourceVisitor;

impl<'de> Visitor<'de> for MergeSourceVisitor {
    type Value = MergeSource;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a map in a YAML merge")
    }

    fn visit_map<M>(self, map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        collect_config_map(map).map(MergeSource)
    }

    fn visit_seq<S>(self, _sequence: S) -> Result<Self::Value, S::Error>
    where
        S: SeqAccess<'de>,
    {
        Err(invalid_merge())
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_string<E>(self, _value: String) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }
}

fn invalid_merge<E: serde::de::Error>() -> E {
    E::custom("map merge requires map or sequence of maps as the value")
}

impl<'de> Visitor<'de> for MergeSourcesVisitor {
    type Value = MergeSources;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a map or sequence of maps for YAML merge")
    }

    fn visit_map<M>(self, map: M) -> Result<Self::Value, M::Error>
    where
        M: MapAccess<'de>,
    {
        collect_config_map(map).map(|config| MergeSources(vec![config]))
    }

    fn visit_seq<S>(self, mut sequence: S) -> Result<Self::Value, S::Error>
    where
        S: SeqAccess<'de>,
    {
        let mut sources = Vec::new();
        while let Some(source) = sequence.next_element::<MergeSource>()? {
            sources.push(source.0);
        }
        Ok(MergeSources(sources))
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_u64<E>(self, _value: u64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_str<E>(self, _value: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_string<E>(self, _value: String) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Err(invalid_merge())
    }
}

/// A scalar string with the coercion rules used by yaml.v3 for Go strings.
pub(crate) struct GoString(pub(crate) String);

impl<'de> Deserialize<'de> for GoString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_string(GoStringVisitor)
    }
}

struct GoStringVisitor;

impl<'de> Visitor<'de> for GoStringVisitor {
    type Value = GoString;

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a string")
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(GoString(value.to_owned()))
    }

    fn visit_borrowed_str<E>(self, value: &'de str) -> Result<Self::Value, E> {
        Ok(GoString(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(GoString(value))
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(GoString(value.to_string()))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(GoString(value.to_string()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(GoString(value.to_string()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
        Ok(GoString(value.to_string()))
    }
}

/// Convert a serde_yaml error to the corresponding yaml.v3 error form where possible.
pub(crate) fn yaml_error(error: &serde_yaml::Error) -> String {
    yaml_error_inner(error)
}

fn yaml_error_with_source(error: &serde_yaml::Error, source: &[u8]) -> String {
    let message = error.to_string();
    if message.contains("unknown anchor") {
        if let Some(anchor) = unknown_alias_name(source) {
            return format!("yaml: unknown anchor '{anchor}' referenced");
        }
    }
    if message.contains("duplicate mapping key ") || message.contains("duplicate entry with key ") {
        if let Some(key) = duplicate_key_from_error(&message) {
            if let Some((first, duplicate)) = duplicate_key_lines(source, &key) {
                return format!(
                    "yaml: unmarshal errors:\n  line {duplicate}: mapping key {} already defined at line {first}",
                    go_quote(&key)
                );
            }
            if let Some(line) = error.location().map(|location| location.line()) {
                return format!(
                    "yaml: unmarshal errors:\n  line {line}: mapping key {} already defined at line {line}",
                    go_quote(&key)
                );
            }
            return format!(
                "yaml: unmarshal errors:\n  mapping key {} already defined",
                go_quote(&key)
            );
        }
    }
    yaml_error(error)
}

fn yaml_error_inner(error: &serde_yaml::Error) -> String {
    let message = error.to_string();
    if message.contains("duplicate mapping key ") {
        if let Some(key) = duplicate_key_from_error(&message) {
            return format!(
                "yaml: unmarshal errors:\n  mapping key {} already defined",
                go_quote(&key)
            );
        }
    }
    let line = error.location().map(|location| location.line());
    let mut detail = message.as_str();
    if let Some(location) = error.location() {
        let suffix = format!(" at line {} column {}", location.line(), location.column());
        detail = detail.strip_suffix(&suffix).unwrap_or(detail);
    }
    let detail = detail
        .replace(
            "domain: invalid type: sequence, expected a string",
            "cannot unmarshal !!seq into string",
        )
        .replace(
            "domain: invalid type: map, expected a string",
            "cannot unmarshal !!map into string",
        )
        .replace(
            "invalid type: sequence, expected a site config mapping",
            r#"cannot unmarshal !!seq into struct { Domain string "yaml:\"domain\"" }"#,
        )
        .replace(
            "invalid type: map, expected a site config mapping",
            r#"cannot unmarshal !!map into struct { Domain string "yaml:\"domain\"" }"#,
        );

    if detail.contains("map merge requires map or sequence of maps as the value") {
        return "yaml: map merge requires map or sequence of maps as the value".to_owned();
    }
    if detail.starts_with("cannot unmarshal ") {
        return match line {
            Some(line) => format!("yaml: unmarshal errors:\n  line {line}: {detail}"),
            None => format!("yaml: unmarshal errors:\n  {detail}"),
        };
    }
    match line {
        Some(line) => format!("yaml: line {line}: {detail}"),
        None => format!("yaml: {detail}"),
    }
}

fn unknown_alias_name(source: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(source).ok()?;
    let mut anchors = HashSet::new();
    for line in text.lines() {
        let content = line.split_once('#').map_or(line, |(before, _)| before);
        for (index, marker) in content.char_indices() {
            if !matches!(marker, '&' | '*') {
                continue;
            }
            let previous = content[..index].chars().last();
            if previous
                .is_some_and(|ch| !ch.is_whitespace() && !matches!(ch, '[' | '{' | ',' | ':'))
            {
                continue;
            }
            let anchor = content[index + 1..]
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
                .collect::<String>();
            if anchor.is_empty() {
                continue;
            }
            if marker == '&' {
                anchors.insert(anchor);
            } else if !anchors.contains(&anchor) {
                return Some(anchor);
            }
        }
    }
    None
}

fn duplicate_key_from_error(message: &str) -> Option<String> {
    let marker = ["duplicate mapping key ", "duplicate entry with key "]
        .into_iter()
        .find(|marker| message.contains(marker))?;
    let start = message.find(marker)? + marker.len();
    let quoted = message[start..].split(" at line ").next().unwrap_or("");
    serde_yaml::from_str::<String>(quoted).ok()
}

fn duplicate_key_lines(source: &[u8], key: &str) -> Option<(usize, usize)> {
    let text = std::str::from_utf8(source).ok()?;
    let mut found = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if let Some((indent, candidate)) = yaml_line_key(line) {
            if candidate == key {
                found.push((indent, index + 1));
            }
        }
    }
    for (index, (indent, first)) in found.iter().enumerate() {
        if let Some((_, duplicate)) = found[index + 1..]
            .iter()
            .find(|(next_indent, _)| next_indent == indent)
        {
            return Some((*first, *duplicate));
        }
    }
    None
}

fn yaml_line_key(line: &str) -> Option<(usize, String)> {
    let without_comment = line.split_once('#').map_or(line, |(before, _)| before);
    let indent = without_comment.len() - without_comment.trim_start().len();
    let content = without_comment.trim();
    let colon = content.find(':')?;
    let raw_key = content[..colon].trim();
    if raw_key.is_empty() || raw_key.contains(['[', ']', '{', '}', ',']) {
        return None;
    }
    let key = if raw_key.starts_with('"') || raw_key.starts_with('\'') {
        serde_yaml::from_str::<String>(raw_key).ok()?
    } else {
        raw_key.to_owned()
    };
    Some((indent, key))
}

fn ignore_quoted_merge_keys(source: &[u8]) -> Vec<u8> {
    let mut normalized = source.to_vec();
    // Choose a replacement that cannot collide with another key in the input.
    let replacement = (b'a'..=b'z')
        .flat_map(|first| (b'a'..=b'z').map(move |second| [first, second]))
        .find(|pair| !source.windows(2).any(|window| window == pair))
        .unwrap_or(*b"x ");
    let mut index = 0;
    while index < normalized.len() {
        match normalized[index] {
            b'#' => {
                while index < normalized.len() && normalized[index] != b'\n' {
                    index += 1;
                }
            }
            quote @ (b'\'' | b'"') => {
                let end = quoted_scalar_end(&normalized, index, quote);
                if is_mapping_key_start(&normalized, index)
                    && end == Some(index + 4)
                    && normalized.get(index + 1..index + 3) == Some(b"<<")
                    && followed_by_colon(&normalized, end.unwrap())
                {
                    normalized[index + 1..index + 3].copy_from_slice(&replacement);
                }
                index = end.unwrap_or(index + 1);
            }
            _ => index += 1,
        }
    }
    normalized
}

fn quoted_scalar_end(source: &[u8], start: usize, quote: u8) -> Option<usize> {
    let mut index = start + 1;
    while index < source.len() {
        match source[index] {
            byte if byte == quote => {
                if quote == b'\'' && source.get(index + 1) == Some(&quote) {
                    index += 2;
                } else {
                    return Some(index + 1);
                }
            }
            b'\\' if quote == b'"' => index += 2,
            _ => index += 1,
        }
    }
    None
}

fn followed_by_colon(source: &[u8], start: usize) -> bool {
    let mut index = start;
    while source.get(index).is_some_and(u8::is_ascii_whitespace) {
        index += 1;
    }
    source.get(index) == Some(&b':')
}

fn is_mapping_key_start(source: &[u8], start: usize) -> bool {
    let line_start = source[..start]
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |position| position + 1);
    let prefix = &source[line_start..start];
    let trimmed = prefix.iter().rev().find(|byte| !byte.is_ascii_whitespace());
    match trimmed {
        None | Some(b'{') | Some(b',') | Some(b'?') => true,
        Some(b'-') => {
            let dash = prefix.iter().rposition(|byte| !byte.is_ascii_whitespace());
            dash == Some(0)
                || dash.is_some_and(|position| prefix[position - 1].is_ascii_whitespace())
        }
        _ => false,
    }
}

fn first_document_bytes(source: &[u8]) -> &[u8] {
    let text = match std::str::from_utf8(source) {
        Ok(text) => text,
        Err(_) => return source,
    };
    let mut seen_content = false;
    for (offset, line) in text.split_inclusive('\n').scan(0, |offset, line| {
        let start = *offset;
        *offset += line.len();
        Some((start, line))
    }) {
        let marker = line.trim_end_matches(['\r', '\n']);
        if marker == "---" {
            if seen_content {
                return &source[..offset];
            }
            seen_content = true;
        } else if marker == "..." {
            return &source[..offset];
        } else if !marker.trim().is_empty() && !marker.trim_start().starts_with('#') {
            seen_content = true;
        }
    }
    source
}

fn valid_domain(domain: &str) -> bool {
    domain.split('.').all(valid_label)
}

fn valid_label(label: &str) -> bool {
    let length = label.chars().count();
    if length == 0 || length > 63 {
        return false;
    }
    let mut characters = label.chars();
    let first = characters.next().unwrap();
    let last = label.chars().last().unwrap();
    let alphanumeric =
        |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '\u{017f}' | '\u{212a}');
    alphanumeric(first) && alphanumeric(last) && characters.all(|ch| alphanumeric(ch) || ch == '-')
}

/// Format a string as Go's `strconv.Quote` does.
pub(crate) fn go_quote(value: &str) -> String {
    use std::fmt::Write;

    let mut quoted = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\x07' => quoted.push_str("\\a"),
            '\x08' => quoted.push_str("\\b"),
            '\x0c' => quoted.push_str("\\f"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            '\x0b' => quoted.push_str("\\v"),
            ch if ch.is_ascii_control() || ch == '\u{007f}' => {
                let _ = write!(quoted, "\\x{:02x}", ch as u32);
            }
            ch if !go_is_print(ch) => {
                let scalar = ch as u32;
                if scalar <= 0xffff {
                    let _ = write!(quoted, "\\u{scalar:04x}");
                } else {
                    let _ = write!(quoted, "\\U{scalar:08x}");
                }
            }
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

fn go_is_print(ch: char) -> bool {
    let scalar = ch as u32;
    if ch.is_control() {
        return false;
    }
    !matches!(
        scalar,
        0x00a0
            | 0x00ad
            | 0x034f
            | 0x061c
            | 0x115f..=0x1160
            | 0x1680
            | 0x17b4..=0x17b5
            | 0x180e
            | 0x2000..=0x200f
            | 0x2028..=0x202f
            | 0x205f..=0x206f
            | 0x3164
            | 0xfe00..=0xfe0f
            | 0xfeff
            | 0xffa0
            | 0xfff9..=0xfffb
            | 0x1bca0..=0x1bca3
            | 0x1d173..=0x1d17a
            | 0xe000..=0xf8ff
            | 0xf0000..=0xffffd
            | 0x100000..=0x10fffd
            | 0xfdd0..=0xfdef
    ) && scalar & 0xffff != 0xfffe
        && scalar & 0xffff != 0xffff
}

#[cfg(test)]
mod tests {
    use super::{go_quote, site_domain};
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP: AtomicUsize = AtomicUsize::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("site-domain-test-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn set_config(&self, yaml: &str) {
            fs::write(self.0.join("site.yaml"), yaml).expect("write site config");
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn parse_error(root: &TempRoot) -> String {
        site_domain(&root.0)
            .unwrap_err()
            .split_once("site.yaml: ")
            .expect("parse error path")
            .1
            .to_owned()
    }

    #[test]
    fn ported_site_domain_cases() {
        let long_label = format!("domain: {}.org\n", "a".repeat(64));
        let cases = [
            (
                "valid",
                "domain: blog.example.org\n",
                Some("blog.example.org"),
            ),
            ("single label", "domain: localhost\n", Some("localhost")),
            ("missing domain", "{}", None),
            ("empty domain", "domain: ''\n", None),
            ("URL", "domain: https://example.org\n", None),
            ("path", "domain: example.org/blog\n", None),
            ("port", "domain: example.org:8080\n", None),
            ("empty label", "domain: example..org\n", None),
            ("invalid label", "domain: -example.org\n", None),
            ("long label", long_label.as_str(), None),
            ("invalid YAML", "domain: [\n", None),
            ("uppercase key", "DOMAIN: upper.example\n", None),
            ("mixed case key", "Domain: mixed.example\n", None),
        ];

        for (name, yaml, expected) in cases {
            let root = TempRoot::new();
            root.set_config(yaml);
            let actual = site_domain(&root.0);
            match expected {
                Some(expected) => assert_eq!(actual.unwrap(), expected, "case: {name}"),
                None => assert!(actual.is_err(), "case accepted: {name}"),
            }
        }
    }

    #[test]
    fn matches_go_regex_rune_length_and_domain_byte_length() {
        let root = TempRoot::new();
        let label = "K".repeat(63);
        root.set_config(&format!("domain: {label}.example\n"));
        assert_eq!(site_domain(&root.0).unwrap(), format!("{label}.example"));

        root.set_config(&format!("domain: {}.example\n", "K".repeat(64)));
        assert!(site_domain(&root.0).is_err());

        let over_byte_limit = format!("{}.{}", "K".repeat(43), "K".repeat(43));
        assert!(over_byte_limit.len() > 253);
        root.set_config(&format!("domain: {over_byte_limit}\n"));
        assert!(site_domain(&root.0).is_err());

        let max_domain = format!(
            "{}.{}.{}.{}",
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(61)
        );
        assert_eq!(max_domain.len(), 253);
        root.set_config(&format!("domain: {max_domain}\n"));
        assert_eq!(site_domain(&root.0).unwrap(), max_domain);
        root.set_config(&format!("domain: {max_domain}e\n"));
        assert!(site_domain(&root.0).is_err());
    }

    #[test]
    fn follows_yaml_v3_scalar_to_string_coercion() {
        let root = TempRoot::new();
        root.set_config("domain: 123\n");
        assert_eq!(site_domain(&root.0).unwrap(), "123");

        root.set_config("domain: true\n");
        assert_eq!(site_domain(&root.0).unwrap(), "true");
        root.set_config("domain: TRUE\n");
        assert_eq!(site_domain(&root.0).unwrap(), "TRUE");
        root.set_config("domain: 012\n");
        assert_eq!(site_domain(&root.0).unwrap(), "012");
        root.set_config("domain: 0x10\n");
        assert_eq!(site_domain(&root.0).unwrap(), "0x10");
        root.set_config("domain: 1_2\n");
        assert!(site_domain(&root.0)
            .unwrap_err()
            .contains("invalid domain \"1_2\""));

        root.set_config("domain: null\n");
        assert!(site_domain(&root.0).unwrap_err().contains("invalid domain"));

        root.set_config("domain: [blog]\n");
        let error = site_domain(&root.0).unwrap_err();
        assert!(
            error.contains("cannot unmarshal !!seq into string"),
            "{error}"
        );

        root.set_config("- domain: blog.example\n");
        let error = site_domain(&root.0).unwrap_err();
        assert!(
            error.contains(
                r#"cannot unmarshal !!seq into struct { Domain string "yaml:\"domain\"" }"#
            ),
            "{error}"
        );

        root.set_config("DOMAIN: upper.example\n");
        assert!(site_domain(&root.0)
            .unwrap_err()
            .contains("invalid domain \"\""));

        root.set_config("domain: K.example\n");
        assert_eq!(site_domain(&root.0).unwrap(), "K.example");
        root.set_config(&format!("domain: {}.example\n", "ſ".repeat(63)));
        assert!(site_domain(&root.0).is_ok());
        root.set_config("domain: é.example\n");
        assert!(site_domain(&root.0).is_err());

        root.set_config("domain: example[foo\n");
        assert!(site_domain(&root.0).unwrap_err().contains("invalid domain"));
    }

    #[test]
    fn handles_yaml_v3_aliases_merges_and_first_document() {
        let root = TempRoot::new();
        root.set_config("domain: &name alias.example\nother: *name\n");
        assert_eq!(site_domain(&root.0).unwrap(), "alias.example");

        root.set_config("base: &base {domain: merged.example}\n<<: *base\n");
        assert_eq!(site_domain(&root.0).unwrap(), "merged.example");

        root.set_config("'<<': {note: literal}\ndomain: quoted.example\n");
        assert_eq!(site_domain(&root.0).unwrap(), "quoted.example");
        root.set_config("'<<': bad\n'x ': ignored\ndomain: quoted.example\n");
        assert_eq!(site_domain(&root.0).unwrap(), "quoted.example");
        root.set_config("{\"<<\": {note: literal}, domain: quoted.example}\n");
        assert_eq!(site_domain(&root.0).unwrap(), "quoted.example");

        root.set_config("<<: [{domain: first.example}, {domain: second.example}]\n");
        assert_eq!(site_domain(&root.0).unwrap(), "first.example");

        root.set_config("<<: {domain: merged.example}\ndomain: explicit.example\n");
        assert_eq!(site_domain(&root.0).unwrap(), "explicit.example");

        root.set_config("domain: first.example\n---\ndomain: second.example\n");
        assert_eq!(site_domain(&root.0).unwrap(), "first.example");

        root.set_config("domain: first.example\n---\n[broken\n");
        assert_eq!(site_domain(&root.0).unwrap(), "first.example");

        root.set_config("other: |\n  [\n  {\n  '<<': {domain: fake.example}\n  domain: fake.example\ndomain: literal.example\n");
        assert_eq!(site_domain(&root.0).unwrap(), "literal.example");

        root.set_config("unknown: >\n  unmatched flow marks: ] }\n  duplicate-looking keys: a: 1, a: 2\ndomain: actual.example\n");
        assert_eq!(site_domain(&root.0).unwrap(), "actual.example");

        root.set_config(
            "unknown: | # valid block with a comment\n  [\n  {\ndomain: block.example\n",
        );
        assert_eq!(site_domain(&root.0).unwrap(), "block.example");
    }

    #[test]
    fn ignores_unknown_values_like_go_yaml() {
        let root = TempRoot::new();
        for yaml in [
            "domain: ok.example\nignored: {a: 1, a: 2}\n",
            "domain: ok.example\nignored: !!timestamp not-a-date\n",
            "domain: ok.example\n'<<': {domain: other.example}\n",
            "0: ignored\ndomain: ok.example\n",
        ] {
            root.set_config(yaml);
            assert_eq!(site_domain(&root.0).unwrap(), "ok.example", "{yaml}");
        }

        for yaml in [
            "domain: ok.example\nignored: [\n",
            "domain: ok.example\nignored: *missing\n",
        ] {
            root.set_config(yaml);
            assert!(site_domain(&root.0).is_err(), "accepted: {yaml}");
        }
    }

    #[test]
    fn rejects_duplicate_root_mapping_keys() {
        let root = TempRoot::new();
        for yaml in [
            "domain: first.example\ndomain: second.example\n",
            "other: first\nother: second\n",
            "domain: [invalid]\ndomain: second.example\n",
        ] {
            root.set_config(yaml);
            let error = site_domain(&root.0).unwrap_err();
            assert!(error.contains("mapping key"), "{error}");
        }
    }

    #[test]
    fn go_quote_matches_go_string_escapes() {
        assert_eq!(go_quote("quote: \"\\\n"), "\"quote: \\\"\\\\\\n\"");
        assert_eq!(
            go_quote("\0\x07\x08\x0c\x0b\x7f"),
            "\"\\x00\\a\\b\\f\\v\\x7f\""
        );
        assert_eq!(go_quote("\u{0085}"), "\"\\u0085\"");
        assert_eq!(
            go_quote("\u{2028}\u{200b}\u{00a0}"),
            "\"\\u2028\\u200b\\u00a0\""
        );
        assert_eq!(go_quote("K"), "\"K\"");
    }

    #[test]
    fn yaml_errors_match_go_reference_forms() {
        let root = TempRoot::new();
        root.set_config("domain: [blog]\n");
        assert_eq!(
            parse_error(&root),
            "yaml: unmarshal errors:\n  line 1: cannot unmarshal !!seq into string"
        );

        root.set_config("- domain: blog.example\n- domain: next.example\n");
        let error = parse_error(&root);
        assert!(
            error.contains("cannot unmarshal !!seq into struct"),
            "{error}"
        );
        assert!(
            error.contains(r#"Domain string "yaml:\"domain\"""#),
            "{error}"
        );

        root.set_config("domain: [\n");
        assert!(parse_error(&root).contains("did not find expected node content"));

        root.set_config("domain: {a: 1, a: 2}\n");
        assert_eq!(
            parse_error(&root),
            "yaml: unmarshal errors:\n  line 1: mapping key \"a\" already defined at line 1"
        );

        root.set_config("{domain: first.example, domain: second.example}\n");
        assert_eq!(
            parse_error(&root),
            "yaml: unmarshal errors:\n  line 1: mapping key \"domain\" already defined at line 1"
        );

        root.set_config("domain:\n  a: 1\n  a: 2\n");
        assert_eq!(
            parse_error(&root),
            "yaml: unmarshal errors:\n  line 3: mapping key \"a\" already defined at line 2"
        );

        root.set_config("domain: first.example\ndomain: second.example\n");
        let error = parse_error(&root);
        assert!(error.contains("line 2: mapping key"), "{error}");
        assert!(error.contains("already defined at line 1"), "{error}");

        for yaml in ["<<: nope\n", "<<: null\n", "<<: [nope]\n"] {
            root.set_config(yaml);
            assert_eq!(
                parse_error(&root),
                "yaml: map merge requires map or sequence of maps as the value"
            );
        }

        root.set_config("domain: *missing\n");
        assert_eq!(
            parse_error(&root),
            "yaml: unknown anchor 'missing' referenced"
        );
    }

    #[test]
    fn reads_updated_config_on_each_call() {
        let root = TempRoot::new();
        root.set_config("domain: first.example\n");
        assert_eq!(site_domain(&root.0).unwrap(), "first.example");

        root.set_config("domain: next.example\n");
        assert_eq!(site_domain(&root.0).unwrap(), "next.example");
    }

    #[test]
    fn reports_missing_file_with_path() {
        let root = TempRoot::new();
        let error = site_domain(&root.0).unwrap_err();
        assert!(error.contains("read site config"), "{error}");
        assert!(error.contains("site.yaml"), "{error}");
    }
}
