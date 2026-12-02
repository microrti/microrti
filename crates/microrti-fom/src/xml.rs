//! Reading OMT DIF XML documents into [`FomModule`]s.
//!
//! The parser checks everything that can be judged on a single module: document structure, mandatory
//! elements, enumeration values, name uniqueness, the naming rules of IEEE 1516.2-2025 3.3.1, the forms
//! of values (4.7, 4.12, 4.14.5, 4.14.6, 4.14.8) and the kinds of data types the module defines and uses
//! itself (6.2.15 to 6.2.20). References to items that may live in other modules (data types,
//! transportation types, dimensions, classes) are resolved when modules are merged.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use roxmltree::{Document, Node};

use crate::check;
use crate::error::{FomError, ModuleRole};
use crate::model::*;

/// Maximum nesting depth of class trees accepted from a document.
pub(crate) const MAX_CLASS_DEPTH: usize = 128;

/// The most `<`, and the most `=`, a document may hold: 1 048 576 of each. The XML parser reserves memory
/// for as many elements and attributes before it reads the document (about 70 bytes each), so this bounds
/// that reservation to about 150 MiB whatever the document; without it, 60 MB of `<` sent by content would
/// have it ask for more than 4 GiB at once. Real modules hold a few hundred thousand at
/// most. A document beyond is `ErrorReadingFOM` / `ErrorReadingMIM`.
pub const MAX_MARKUP: usize = 1 << 20;

/// Parses and validates one OMT DIF XML document.
///
/// Accepts the 2025 namespace and, mapped onto the 2025 model, the 2010 namespace. The character encoding
/// is taken from the byte order mark or the XML declaration: UTF-8, UTF-16 (with byte order mark or
/// recognizable from the first bytes), US-ASCII and ISO-8859-1 are supported.
///
/// Errors are labelled for a FOM module; use [`parse_mim`] or [`FomError::into_mim`] for a MIM.
pub fn parse_module(designator: &str, content: &[u8]) -> Result<FomModule, FomError> {
    let text = decode(designator, content)?;
    check_markup(designator, &text)?;
    let document = Document::parse(&text).map_err(|error| FomError::ErrorReading {
        role: ModuleRole::Fom,
        designator: designator.to_owned(),
        reason: format!("not a well-formed XML document: {error}"),
    })?;
    let root = document.root_element();
    let parser = Parser::for_root(designator, root)?;
    parser.module(root, content)
}

/// Parses a user-supplied MIM: like [`parse_module`], but the designator must not be `"HLAstandardMIM"`
/// (4.5) and errors map to the `...MIM` exceptions.
pub fn parse_mim(designator: &str, content: &[u8]) -> Result<FomModule, FomError> {
    if designator == STANDARD_MIM_DESIGNATOR {
        return Err(FomError::DesignatorIsHlaStandardMim);
    }
    parse_module(designator, content).map_err(FomError::into_mim)
}

/// Reads and parses a module from the file system; the designator is the path as given.
///
/// A file that cannot be opened is a `CouldNotOpen` error, a failure while reading it an `ErrorReading`
/// error.
pub fn read_module_file(path: impl AsRef<Path>) -> Result<FomModule, FomError> {
    use std::io::Read;

    let path = path.as_ref();
    let designator = path.to_string_lossy().into_owned();
    let mut file = std::fs::File::open(path).map_err(|error| FomError::CouldNotOpen {
        role: ModuleRole::Fom,
        designator: designator.clone(),
        reason: error.to_string(),
    })?;
    let mut content = Vec::new();
    file.read_to_end(&mut content).map_err(|error| FomError::ErrorReading {
        role: ModuleRole::Fom,
        designator: designator.clone(),
        reason: error.to_string(),
    })?;
    parse_module(&designator, &content)
}

// ---------------------------------------------------------------------------------------------------
// Character decoding
// ---------------------------------------------------------------------------------------------------

/// Refuses a document with more than [`MAX_MARKUP`] `<` or `=`, before the parser reserves memory for
/// them. The reason quotes nothing of the document.
fn check_markup(designator: &str, text: &str) -> Result<(), FomError> {
    let (mut opening, mut equals) = (0_usize, 0_usize);
    for byte in text.bytes() {
        match byte {
            b'<' => opening += 1,
            b'=' => equals += 1,
            _ => {}
        }
    }
    if opening > MAX_MARKUP || equals > MAX_MARKUP {
        return Err(reading_error(
            designator,
            format!("the document holds more than {MAX_MARKUP} '<' or '=': more markup than the RTI reads"),
        ));
    }
    Ok(())
}

fn reading_error(designator: &str, reason: impl Into<String>) -> FomError {
    FomError::ErrorReading { role: ModuleRole::Fom, designator: designator.to_owned(), reason: reason.into() }
}

pub(crate) fn decode(designator: &str, content: &[u8]) -> Result<String, FomError> {
    if content.is_empty() {
        return Err(reading_error(designator, "the document is empty"));
    }
    if content.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) || content.starts_with(&[0x00, 0x00, 0xFE, 0xFF]) {
        return Err(reading_error(designator, "the character encoding UTF-32 is not supported"));
    }
    if let Some(rest) = content.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return decode_utf8(designator, rest);
    }
    if let Some(rest) = content.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(designator, rest, false);
    }
    if let Some(rest) = content.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(designator, rest, true);
    }
    if content.starts_with(&[b'<', 0x00]) {
        return decode_utf16(designator, content, false);
    }
    if content.starts_with(&[0x00, b'<']) {
        return decode_utf16(designator, content, true);
    }
    match declared_encoding(content).as_deref() {
        None | Some("utf-8") | Some("utf8") => decode_utf8(designator, content),
        Some("us-ascii") | Some("ascii") => {
            if content.is_ascii() {
                decode_utf8(designator, content)
            } else {
                Err(reading_error(designator, "the document declares US-ASCII but contains other bytes"))
            }
        }
        Some("iso-8859-1") | Some("iso_8859-1") | Some("latin1") | Some("l1") => {
            Ok(content.iter().map(|&byte| char::from(byte)).collect())
        }
        Some(other) if other.starts_with("utf-16") || other.starts_with("utf16") => Err(reading_error(
            designator,
            format!("the document declares the encoding '{other}' but is not encoded in UTF-16"),
        )),
        Some(other) => {
            Err(reading_error(designator, format!("the character encoding '{other}' is not supported")))
        }
    }
}

fn decode_utf8(designator: &str, bytes: &[u8]) -> Result<String, FomError> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text.to_owned()),
        Err(error) => Err(reading_error(
            designator,
            format!("invalid UTF-8 byte sequence at offset {}", error.valid_up_to()),
        )),
    }
}

fn decode_utf16(designator: &str, bytes: &[u8], big_endian: bool) -> Result<String, FomError> {
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(reading_error(designator, "a UTF-16 document has an odd number of bytes"));
    }
    let units: Vec<u16> = pairs
        .iter()
        .map(|pair| if big_endian { u16::from_be_bytes(*pair) } else { u16::from_le_bytes(*pair) })
        .collect();
    let text = String::from_utf16(&units)
        .map_err(|_| reading_error(designator, "invalid UTF-16 sequence (unpaired surrogate)"))?;
    // The declaration of a decoded UTF-16 document still names UTF-16; the XML parser works on text.
    Ok(text)
}

/// The value of `encoding` in the XML declaration, lower case, when the document starts with one.
fn declared_encoding(content: &[u8]) -> Option<String> {
    let head = &content[..content.len().min(256)];
    if !head.starts_with(b"<?xml") {
        return None;
    }
    let end = head.windows(2).position(|pair| pair == b"?>")?;
    let declaration = std::str::from_utf8(&head[..end]).ok()?;
    let after = &declaration[declaration.find("encoding")? + "encoding".len()..];
    let after = after.trim_start().strip_prefix('=')?.trim_start();
    let quote = after.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let value = &after[1..];
    let value = &value[..value.find(quote)?];
    Some(value.trim().to_ascii_lowercase())
}

// ---------------------------------------------------------------------------------------------------
// Document structure
// ---------------------------------------------------------------------------------------------------

struct Parser<'d> {
    designator: &'d str,
    namespace: &'static str,
    version: OmtVersion,
}

fn node_text(node: Node<'_, '_>) -> String {
    let mut text = String::new();
    for child in node.children() {
        if child.is_text()
            && let Some(part) = child.text()
        {
            text.push_str(part);
        }
    }
    text.trim().to_owned()
}

fn parse_decimal(text: &str) -> Option<f64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || digits.bytes().filter(|b| *b == b'.').count() > 1
        || !digits.bytes().any(|b| b.is_ascii_digit())
    {
        return None;
    }
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

impl<'d> Parser<'d> {
    fn for_root(designator: &'d str, root: Node<'_, '_>) -> Result<Self, FomError> {
        let invalid = |reason: String| FomError::Invalid {
            role: ModuleRole::Fom,
            designator: designator.to_owned(),
            path: "document root".to_owned(),
            reason,
        };
        let tag = root.tag_name();
        if tag.name() != "objectModel" {
            return Err(invalid(format!("the root element is '{}', expected 'objectModel'", tag.name())));
        }
        let (namespace, version) = match tag.namespace() {
            Some(NAMESPACE_2025) => (NAMESPACE_2025, OmtVersion::Hla2025),
            Some(NAMESPACE_2010) => (NAMESPACE_2010, OmtVersion::Hla2010),
            Some(other) => {
                return Err(invalid(format!(
                    "the namespace '{other}' is not an HLA object model namespace \
                     (expected '{NAMESPACE_2025}' or '{NAMESPACE_2010}')"
                )));
            }
            None => {
                return Err(invalid(format!(
                    "the root element has no namespace (expected '{NAMESPACE_2025}' or '{NAMESPACE_2010}')"
                )));
            }
        };
        Ok(Parser { designator, namespace, version })
    }

    fn invalid(&self, path: &str, reason: impl Into<String>) -> FomError {
        FomError::Invalid {
            role: ModuleRole::Fom,
            designator: self.designator.to_owned(),
            path: path.to_owned(),
            reason: reason.into(),
        }
    }

    /// Child elements of `node` with the given local name in the document namespace.
    fn elements<'a, 'i>(&self, node: Node<'a, 'i>, name: &str) -> Vec<Node<'a, 'i>> {
        node.children()
            .filter(|child| {
                child.is_element()
                    && child.tag_name().name() == name
                    && child.tag_name().namespace() == Some(self.namespace)
            })
            .collect()
    }

    /// The single child element with that name, if any; more than one is an error.
    fn element<'a, 'i>(
        &self,
        node: Node<'a, 'i>,
        name: &str,
        path: &str,
    ) -> Result<Option<Node<'a, 'i>>, FomError> {
        let mut found = self.elements(node, name);
        if found.len() > 1 {
            return Err(self.invalid(
                path,
                format!("element '{name}' occurs {} times, at most one is allowed", found.len()),
            ));
        }
        Ok(found.pop())
    }

    /// Text of an optional child element; an absent or empty element gives `None`.
    fn opt_text(&self, node: Node<'_, '_>, name: &str, path: &str) -> Result<Option<String>, FomError> {
        Ok(self.element(node, name, path)?.map(node_text).filter(|text| !text.is_empty()))
    }

    /// Text of a mandatory child element.
    fn req_text(&self, node: Node<'_, '_>, name: &str, path: &str) -> Result<String, FomError> {
        self.opt_text(node, name, path)?
            .ok_or_else(|| self.invalid(path, format!("the mandatory element '{name}' is missing or empty")))
    }

    /// A mandatory element that names another item (for example a qualified class name): no white space.
    fn reference(&self, node: Node<'_, '_>, element: &str, path: &str) -> Result<String, FomError> {
        let name = self.req_text(node, element, path)?;
        if name.chars().any(char::is_whitespace) {
            return Err(self.invalid(path, format!("the name '{name}' contains white space")));
        }
        Ok(name)
    }

    /// The mandatory `name` child (or another naming element) of an item the module defines, checked
    /// against the naming rules of 3.3.1 (the reserved name "NA" is refused).
    fn identifier(&self, node: Node<'_, '_>, element: &str, path: &str) -> Result<String, FomError> {
        let name = self.req_text(node, element, path)?;
        check::name(&name, false).map_err(|reason| self.invalid(path, reason))?;
        Ok(name)
    }

    fn class_name(&self, node: Node<'_, '_>, path: &str) -> Result<String, FomError> {
        self.identifier(node, "name", path)
    }

    /// An optional naming element checked against 3.3.1; `allow_na` tolerates "NA".
    fn opt_identifier(
        &self,
        node: Node<'_, '_>,
        element: &str,
        path: &str,
        allow_na: bool,
    ) -> Result<Option<String>, FomError> {
        let name = self.opt_text(node, element, path)?;
        if let Some(name) = &name {
            check::name(name, allow_na).map_err(|reason| self.invalid(path, reason))?;
        }
        Ok(name)
    }

    fn enum_value<T: XmlEnum>(
        &self,
        node: Node<'_, '_>,
        name: &str,
        path: &str,
    ) -> Result<Option<T>, FomError> {
        let Some(text) = self.opt_text(node, name, path)? else {
            return Ok(None);
        };
        match T::from_xml_name(&text) {
            Some(value) => Ok(Some(value)),
            None => {
                let allowed: Vec<&str> = T::all().iter().map(|value| value.xml_name()).collect();
                Err(self.invalid(
                    path,
                    format!(
                        "element '{name}' has the value '{text}', expected one of: {}",
                        allowed.join(", ")
                    ),
                ))
            }
        }
    }

    fn module(&self, root: Node<'_, '_>, content: &[u8]) -> Result<FomModule, FomError> {
        let top = "objectModel";
        let identification = match self.element(root, "modelIdentification", top)? {
            Some(node) => {
                let path = "modelIdentification";
                ModelIdentification {
                    name: self.opt_text(node, "name", path)?,
                    model_type: self.opt_text(node, "type", path)?,
                    version: self.opt_text(node, "version", path)?,
                    modification_date: self.opt_text(node, "modificationDate", path)?,
                    description: self.opt_text(node, "description", path)?,
                }
            }
            None => ModelIdentification::default(),
        };

        let object_root = match self.element(root, "objects", top)? {
            Some(objects) => match self.element(objects, "objectClass", "objects")? {
                Some(node) => {
                    let mut scope = BTreeSet::new();
                    let class = self.object_class(node, "", 0, &mut scope)?;
                    if class.name != OBJECT_ROOT {
                        return Err(self.invalid(
                            "objects",
                            format!("the root object class is '{}', expected '{OBJECT_ROOT}'", class.name),
                        ));
                    }
                    Some(class)
                }
                None => None,
            },
            None => None,
        };

        let interaction_root = match self.element(root, "interactions", top)? {
            Some(interactions) => match self.element(interactions, "interactionClass", "interactions")? {
                Some(node) => {
                    let mut scope = BTreeSet::new();
                    let class = self.interaction_class(node, "", 0, &mut scope)?;
                    if class.name != INTERACTION_ROOT {
                        return Err(self.invalid(
                            "interactions",
                            format!(
                                "the root interaction class is '{}', expected '{INTERACTION_ROOT}'",
                                class.name
                            ),
                        ));
                    }
                    Some(class)
                }
                None => None,
            },
            None => None,
        };

        let dimensions = match self.element(root, "dimensions", top)? {
            Some(node) => self.dimensions(node)?,
            None => Vec::new(),
        };
        let time = match self.element(root, "time", top)? {
            Some(node) => self.time(node)?,
            None => TimeTypes::default(),
        };
        let transportations = match self.element(root, "transportations", top)? {
            Some(node) => self.transportations(node)?,
            None => Vec::new(),
        };
        let switches = match self.element(root, "switches", top)? {
            Some(node) => self.switches(node)?,
            None => BTreeMap::new(),
        };
        let update_rates = match self.element(root, "updateRates", top)? {
            Some(node) => self.update_rates(node)?,
            None => Vec::new(),
        };
        let data_types = match self.element(root, "dataTypes", top)? {
            Some(node) => self.data_types(node)?,
            None => Vec::new(),
        };
        check::time_kinds(&time, |name| data_types.iter().find(|data_type| data_type.name() == name))
            .map_err(|(path, reason)| self.invalid(&path, reason))?;

        Ok(FomModule {
            designator: self.designator.to_owned(),
            content: content.to_vec(),
            version: self.version,
            identification,
            object_root,
            interaction_root,
            dimensions,
            time,
            transportations,
            switches,
            update_rates,
            data_types,
        })
    }

    /// Names listed in a `dimensions` child (`dimension` elements), duplicates removed.
    fn dimension_refs(&self, node: Node<'_, '_>, path: &str, into: &mut Vec<String>) -> Result<(), FomError> {
        if let Some(list) = self.element(node, "dimensions", path)? {
            for dimension in self.elements(list, "dimension") {
                let name = node_text(dimension);
                // "NA" marks "no dimension" in 2010 documents.
                if !name.is_empty() && name != "NA" && !into.contains(&name) {
                    into.push(name);
                }
            }
        }
        Ok(())
    }

    fn object_class(
        &self,
        node: Node<'_, '_>,
        parent: &str,
        depth: usize,
        scope: &mut BTreeSet<String>,
    ) -> Result<ObjectClassDef, FomError> {
        let parent_path =
            if parent.is_empty() { "objects".to_owned() } else { format!("objectClass {parent}") };
        if depth >= MAX_CLASS_DEPTH {
            return Err(self.invalid(
                &parent_path,
                format!("object classes are nested deeper than {MAX_CLASS_DEPTH} levels"),
            ));
        }
        let name = self.class_name(node, &format!("a subclass in {parent_path}"))?;
        let qualified = if parent.is_empty() { name.clone() } else { format!("{parent}.{name}") };
        let path = format!("objectClass {qualified}");

        let sharing = self.enum_value::<Sharing>(node, "sharing", &path)?;
        let semantics = self.opt_text(node, "semantics", &path)?;
        let mut dimensions = Vec::new();
        self.dimension_refs(node, &path, &mut dimensions)?;

        let mut directed_interactions: Vec<DirectedInteractionDef> = Vec::new();
        for directed in self.elements(node, "directedInteraction") {
            let di_path = format!("a directedInteraction of {path}");
            let di_name = self.reference(directed, "name", &di_path)?;
            let di_path = format!("directedInteraction {di_name} of {path}");
            let di_sharing = self.enum_value::<Sharing>(directed, "sharing", &di_path)?;
            if directed_interactions.iter().any(|existing| existing.name == di_name) {
                return Err(self.invalid(&di_path, "the directed interaction is listed twice for this class"));
            }
            directed_interactions.push(DirectedInteractionDef { name: di_name, sharing: di_sharing });
        }

        let mut attributes = Vec::new();
        let mut declared: Vec<String> = Vec::new();
        for attribute in self.elements(node, "attribute") {
            let def = self.attribute(attribute, &qualified, &mut dimensions)?;
            if !scope.insert(def.name.clone()) {
                let reason = if declared.contains(&def.name) {
                    "the attribute is declared twice in this class"
                } else {
                    "the attribute is already declared by a superclass"
                };
                return Err(self.invalid(&format!("attribute {qualified}.{}", def.name), reason));
            }
            declared.push(def.name.clone());
            attributes.push(def);
        }

        let mut subclasses: Vec<ObjectClassDef> = Vec::new();
        let mut sibling_names = BTreeSet::new();
        for child in self.elements(node, "objectClass") {
            let class = self.object_class(child, &qualified, depth + 1, scope)?;
            if !sibling_names.insert(class.name.clone()) {
                return Err(self.invalid(
                    &format!("objectClass {qualified}.{}", class.name),
                    "the class is defined twice under the same superclass",
                ));
            }
            subclasses.push(class);
        }
        for name in &declared {
            scope.remove(name);
        }

        Ok(ObjectClassDef {
            name,
            sharing,
            semantics,
            attributes,
            directed_interactions,
            dimensions,
            subclasses,
        })
    }

    fn attribute(
        &self,
        node: Node<'_, '_>,
        class: &str,
        class_dimensions: &mut Vec<String>,
    ) -> Result<AttributeDef, FomError> {
        let name = self.identifier(node, "name", &format!("an attribute of objectClass {class}"))?;
        let path = format!("attribute {class}.{name}");
        let value_required = match self.opt_text(node, "valueRequired", &path)? {
            None => None,
            Some(text) => {
                match text.as_str() {
                    "true" => Some(true),
                    "false" => Some(false),
                    other => {
                        return Err(self.invalid(
                        &path,
                        format!("element 'valueRequired' has the value '{other}', expected one of: true, false"),
                    ));
                    }
                }
            }
        };
        let transportation = self.opt_text(node, "transportation", &path)?.ok_or_else(|| {
            self.invalid(&path, "the mandatory element 'transportation' is missing or empty")
        })?;
        let order = self
            .enum_value::<OrderType>(node, "order", &path)?
            .ok_or_else(|| self.invalid(&path, "the mandatory element 'order' is missing or empty"))?;
        if self.version == OmtVersion::Hla2010 {
            // 2010 lists the available dimensions per attribute; 2025 associates them with the class.
            self.dimension_refs(node, &path, class_dimensions)?;
        }
        Ok(AttributeDef {
            data_type: self.opt_text(node, "dataType", &path)?,
            update_type: self.enum_value::<UpdateType>(node, "updateType", &path)?,
            update_condition: self.opt_text(node, "updateCondition", &path)?,
            value_required,
            ownership: self.enum_value::<Ownership>(node, "ownership", &path)?,
            sharing: self.enum_value::<Sharing>(node, "sharing", &path)?,
            transportation,
            order,
            semantics: self.opt_text(node, "semantics", &path)?,
            name,
        })
    }

    fn interaction_class(
        &self,
        node: Node<'_, '_>,
        parent: &str,
        depth: usize,
        scope: &mut BTreeSet<String>,
    ) -> Result<InteractionClassDef, FomError> {
        let parent_path =
            if parent.is_empty() { "interactions".to_owned() } else { format!("interactionClass {parent}") };
        if depth >= MAX_CLASS_DEPTH {
            return Err(self.invalid(
                &parent_path,
                format!("interaction classes are nested deeper than {MAX_CLASS_DEPTH} levels"),
            ));
        }
        let name = self.class_name(node, &format!("a subclass in {parent_path}"))?;
        let qualified = if parent.is_empty() { name.clone() } else { format!("{parent}.{name}") };
        let path = format!("interactionClass {qualified}");

        let sharing = self.enum_value::<Sharing>(node, "sharing", &path)?;
        let transportation = self.opt_text(node, "transportation", &path)?;
        let order = self.enum_value::<OrderType>(node, "order", &path)?;
        if transportation.is_some() != order.is_some() {
            let (present, missing) = if transportation.is_some() {
                ("transportation", "order")
            } else {
                ("order", "transportation")
            };
            return Err(self.invalid(
                &path,
                format!("the class has '{present}' but not '{missing}': a definition needs both"),
            ));
        }
        if sharing.is_some() && transportation.is_none() {
            // Clause 3: a description with a publish/subscribe indicator is a regular one, not
            // scaffolding; 4.6.2: every interaction class has its transportation and order.
            return Err(self.invalid(
                &path,
                "the class has 'sharing', so it is a regular definition (not scaffolding), but neither \
                 'transportation' nor 'order' (4.6.2)",
            ));
        }
        let semantics = self.opt_text(node, "semantics", &path)?;
        let mut dimensions = Vec::new();
        self.dimension_refs(node, &path, &mut dimensions)?;

        let mut parameters = Vec::new();
        let mut declared: Vec<String> = Vec::new();
        for parameter in self.elements(node, "parameter") {
            let p_name =
                self.identifier(parameter, "name", &format!("a parameter of interactionClass {qualified}"))?;
            let p_path = format!("parameter {qualified}.{p_name}");
            if !scope.insert(p_name.clone()) {
                let reason = if declared.contains(&p_name) {
                    "the parameter is declared twice in this class"
                } else {
                    "the parameter is already declared by a superclass"
                };
                return Err(self.invalid(&p_path, reason));
            }
            declared.push(p_name.clone());
            parameters.push(ParameterDef {
                data_type: self.opt_text(parameter, "dataType", &p_path)?,
                semantics: self.opt_text(parameter, "semantics", &p_path)?,
                name: p_name,
            });
        }

        let mut subclasses: Vec<InteractionClassDef> = Vec::new();
        let mut sibling_names = BTreeSet::new();
        for child in self.elements(node, "interactionClass") {
            let class = self.interaction_class(child, &qualified, depth + 1, scope)?;
            if !sibling_names.insert(class.name.clone()) {
                return Err(self.invalid(
                    &format!("interactionClass {qualified}.{}", class.name),
                    "the class is defined twice under the same superclass",
                ));
            }
            subclasses.push(class);
        }
        for name in &declared {
            scope.remove(name);
        }

        Ok(InteractionClassDef {
            name,
            sharing,
            transportation,
            order,
            semantics,
            parameters,
            dimensions,
            subclasses,
        })
    }

    fn dimensions(&self, table: Node<'_, '_>) -> Result<Vec<DimensionDef>, FomError> {
        let mut result: Vec<DimensionDef> = Vec::new();
        let mut names = BTreeSet::new();
        for node in self.elements(table, "dimension") {
            let name = self.identifier(node, "name", "a dimension of the dimension table")?;
            let path = format!("dimension {name}");
            if !names.insert(name.clone()) {
                return Err(self.invalid(&path, "the dimension is defined twice"));
            }
            let mut input_data_types = Vec::new();
            match self.version {
                OmtVersion::Hla2025 => {
                    if let Some(list) = self.element(node, "inputDataTypes", &path)? {
                        for data_type in self.elements(list, "dataType") {
                            let text = node_text(data_type);
                            if !text.is_empty() {
                                input_data_types.push(text);
                            }
                        }
                    }
                }
                OmtVersion::Hla2010 => {
                    if let Some(text) = self.opt_text(node, "dataType", &path)? {
                        input_data_types.push(text);
                    }
                }
            }
            let upper_bound = match self.opt_text(node, "upperBound", &path)? {
                None => None,
                Some(text) => match text.parse::<u64>() {
                    Ok(value) if value > 0 && text.bytes().all(|b| b.is_ascii_digit()) => Some(value),
                    _ => {
                        return Err(self.invalid(
                            &path,
                            format!(
                                "element 'upperBound' has the value '{text}', expected a positive integer"
                            ),
                        ));
                    }
                },
            };
            let value = match self.opt_text(node, "value", &path)? {
                None => None,
                Some(text) => Some(DimensionDefault::parse(&text).ok_or_else(|| {
                    self.invalid(
                        &path,
                        format!(
                            "element 'value' has the value '{text}', expected 'Excluded', a number, \
                             '[n)' or a non-empty range '[a..b)'"
                        ),
                    )
                })?),
            };
            if let (Some(bound), Some(default)) = (upper_bound, value)
                && let Some((_, upper)) = default.range()
                && upper > bound
            {
                return Err(self.invalid(
                    &path,
                    format!(
                        "the value when unspecified {default} is not within [0, {bound}), the range of the \
                         upper bound (4.7.2, 6.2.7)"
                    ),
                ));
            }
            result.push(DimensionDef {
                input_data_types,
                input_data_description: self.opt_text(node, "inputDataDescription", &path)?,
                upper_bound,
                normalization: self.opt_text(node, "normalization", &path)?,
                output_data_semantics: self.opt_text(node, "outputDataSemantics", &path)?,
                value,
                name,
            });
        }
        Ok(result)
    }

    fn time(&self, node: Node<'_, '_>) -> Result<TimeTypes, FomError> {
        let (time_element, interval_element) = match self.version {
            OmtVersion::Hla2025 => ("logicalTime", "logicalTimeInterval"),
            OmtVersion::Hla2010 => ("timeStamp", "lookahead"),
        };
        let data_type = |element: &str| -> Result<Option<String>, FomError> {
            match self.element(node, element, "time")? {
                Some(child) => self.opt_text(child, "dataType", &format!("time/{element}")),
                None => Ok(None),
            }
        };
        Ok(TimeTypes {
            logical_time: data_type(time_element)?,
            logical_time_interval: data_type(interval_element)?,
        })
    }

    fn transportations(&self, table: Node<'_, '_>) -> Result<Vec<TransportationDef>, FomError> {
        let mut result: Vec<TransportationDef> = Vec::new();
        let mut names = BTreeSet::new();
        for node in self.elements(table, "transportation") {
            let name = self.identifier(node, "name", "a transportation of the transportation type table")?;
            let path = format!("transportation {name}");
            if !names.insert(name.clone()) {
                return Err(self.invalid(&path, "the transportation type is defined twice"));
            }
            let reliable = match self.req_text(node, "reliable", &path)?.as_str() {
                "Yes" => true,
                "No" => false,
                other => {
                    return Err(self.invalid(
                        &path,
                        format!("element 'reliable' has the value '{other}', expected one of: Yes, No"),
                    ));
                }
            };
            result.push(TransportationDef {
                reliable,
                semantics: self.opt_text(node, "semantics", &path)?,
                name,
            });
        }
        Ok(result)
    }

    fn switches(&self, table: Node<'_, '_>) -> Result<BTreeMap<Switch, SwitchValue>, FomError> {
        let mut result = BTreeMap::new();
        for &switch in Switch::ALL {
            let path = format!("switch {}", switch.name());
            let Some(node) = self.element(table, switch.name(), &path)? else {
                continue;
            };
            let value = if switch == Switch::AutomaticResignAction {
                let text = node.attribute("resignAction").unwrap_or("NoAction").trim();
                match ResignAction::from_name(text) {
                    Some(action) => SwitchValue::ResignAction(action),
                    None => {
                        let allowed: Vec<&str> = ResignAction::ALL.iter().map(|a| a.name()).collect();
                        return Err(self.invalid(
                            &path,
                            format!(
                                "attribute 'resignAction' has the value '{text}', expected one of: {}",
                                allowed.join(", ")
                            ),
                        ));
                    }
                }
            } else {
                match node.attribute("isEnabled").unwrap_or("false").trim() {
                    "true" | "1" => SwitchValue::Enabled(true),
                    "false" | "0" => SwitchValue::Enabled(false),
                    other => {
                        return Err(self.invalid(
                            &path,
                            format!("attribute 'isEnabled' has the value '{other}', expected true or false"),
                        ));
                    }
                }
            };
            result.insert(switch, value);
        }
        Ok(result)
    }

    fn update_rates(&self, table: Node<'_, '_>) -> Result<Vec<UpdateRateDef>, FomError> {
        let mut result: Vec<UpdateRateDef> = Vec::new();
        let mut names = BTreeSet::new();
        for node in self.elements(table, "updateRate") {
            let name = self.identifier(node, "name", "an updateRate of the update rate table")?;
            let path = format!("updateRate {name}");
            if !names.insert(name.clone()) {
                return Err(self.invalid(&path, "the update rate is defined twice"));
            }
            let text = self.req_text(node, "rate", &path)?;
            let rate = parse_decimal(&text).filter(|rate| *rate > 0.0).ok_or_else(|| {
                self.invalid(
                    &path,
                    format!(
                        "element 'rate' has the value '{text}', expected a decimal number greater than zero \
                         (4.12.2, 6.2.12)"
                    ),
                )
            })?;
            result.push(UpdateRateDef { rate, semantics: self.opt_text(node, "semantics", &path)?, name });
        }
        Ok(result)
    }

    fn data_types(&self, tables: Node<'_, '_>) -> Result<Vec<DataType>, FomError> {
        let mut result = Vec::new();
        let mut names: BTreeMap<String, DataTypeKind> = BTreeMap::new();
        for &kind in DataTypeKind::ALL {
            let Some(table) = self.element(tables, kind.table_element(), "dataTypes")? else {
                continue;
            };
            for node in self.elements(table, kind.entry_element()) {
                let name = self.identifier(
                    node,
                    "name",
                    &format!("a {} of {}", kind.entry_element(), kind.table_element()),
                )?;
                let path = format!("dataType {name}");
                if let Some(previous) = names.insert(name.clone(), kind) {
                    return Err(self.invalid(
                        &path,
                        format!("the name is defined twice in this module (as {previous} and as {kind})"),
                    ));
                }
                result.push(self.data_type(kind, node, name, &path)?);
            }
        }
        // Rules between the data types of this module (the merge repeats them with the whole FDD).
        let local: BTreeMap<&str, &DataType> =
            result.iter().map(|data_type| (data_type.name(), data_type)).collect();
        for data_type in &result {
            check::local(data_type, |name| local.get(name).copied())
                .map_err(|reason| self.invalid(&format!("dataType {}", data_type.name()), reason))?;
        }
        Ok(result)
    }

    fn data_type(
        &self,
        kind: DataTypeKind,
        node: Node<'_, '_>,
        name: String,
        path: &str,
    ) -> Result<DataType, FomError> {
        Ok(match kind {
            DataTypeKind::Basic => {
                let size = match self.opt_text(node, "size", path)? {
                    None => None,
                    Some(text) => Some(text.parse::<u32>().map_err(|_| {
                        self.invalid(
                            path,
                            format!("element 'size' has the value '{text}', expected a number of bits"),
                        )
                    })?),
                };
                DataType::Basic(BasicData {
                    name,
                    size,
                    interpretation: self.opt_text(node, "interpretation", path)?,
                    endian: self.enum_value::<Endian>(node, "endian", path)?,
                    encoding: self.opt_text(node, "encoding", path)?,
                })
            }
            DataTypeKind::Simple => DataType::Simple(SimpleData {
                name,
                representation: self.opt_text(node, "representation", path)?,
                units: self.opt_text(node, "units", path)?,
                resolution: self.opt_text(node, "resolution", path)?,
                accuracy: self.opt_text(node, "accuracy", path)?,
                semantics: self.opt_text(node, "semantics", path)?,
            }),
            DataTypeKind::Reference => DataType::Reference(ReferenceData {
                name,
                representation: self.req_text(node, "representation", path)?,
                reference_class: self.req_text(node, "referenceClass", path)?,
                referenced_attribute: self.req_text(node, "referencedAttribute", path)?,
                semantics: self.opt_text(node, "semantics", path)?,
            }),
            DataTypeKind::Enumerated => {
                let mut enumerators: Vec<Enumerator> = Vec::new();
                let mut names = BTreeSet::new();
                for enumerator in self.elements(node, "enumerator") {
                    let e_path = format!("an enumerator of {path}");
                    let e_name = self.req_text(enumerator, "name", &e_path)?;
                    check::name(&e_name, true).map_err(|reason| self.invalid(&e_path, reason))?;
                    if !names.insert(e_name.clone()) {
                        return Err(self.invalid(path, format!("the enumerator '{e_name}' is defined twice")));
                    }
                    let values = self
                        .elements(enumerator, "value")
                        .into_iter()
                        .map(node_text)
                        .filter(|value| !value.is_empty())
                        .collect();
                    enumerators.push(Enumerator { name: e_name, values });
                }
                let data = EnumeratedData {
                    name,
                    representation: self.opt_text(node, "representation", path)?,
                    semantics: self.opt_text(node, "semantics", path)?,
                    enumerators,
                };
                DataType::Enumerated(data)
            }
            DataTypeKind::Array => DataType::Array(ArrayData {
                name,
                data_type: self.opt_text(node, "dataType", path)?,
                cardinality: match self.opt_text(node, "cardinality", path)? {
                    Some(text) => {
                        check::cardinality(&text).map_err(|reason| self.invalid(path, reason))?;
                        Some(text)
                    }
                    None => None,
                },
                encoding: self.opt_text(node, "encoding", path)?,
                semantics: self.opt_text(node, "semantics", path)?,
            }),
            DataTypeKind::FixedRecord => {
                let mut fields: Vec<RecordField> = Vec::new();
                let mut names = BTreeSet::new();
                for field in self.elements(node, "field") {
                    let f_path = format!("a field of {path}");
                    let f_name = self.identifier(field, "name", &f_path)?;
                    if !names.insert(f_name.clone()) {
                        return Err(self.invalid(path, format!("the field '{f_name}' is defined twice")));
                    }
                    fields.push(RecordField {
                        data_type: self.opt_text(field, "dataType", &f_path)?,
                        semantics: self.opt_text(field, "semantics", &f_path)?,
                        name: f_name,
                    });
                }
                DataType::FixedRecord(FixedRecordData {
                    name,
                    encoding: self.opt_text(node, "encoding", path)?,
                    semantics: self.opt_text(node, "semantics", path)?,
                    fields,
                })
            }
            DataTypeKind::VariantRecord => {
                let mut alternatives: Vec<Alternative> = Vec::new();
                for alternative in self.elements(node, "alternative") {
                    let a_path = format!("an alternative of {path}");
                    alternatives.push(Alternative {
                        enumerator: self.opt_text(alternative, "enumerator", &a_path)?,
                        // "NA" marks an alternative without data.
                        name: self.opt_identifier(alternative, "name", &a_path, true)?,
                        data_type: self.opt_text(alternative, "dataType", &a_path)?,
                        semantics: self.opt_text(alternative, "semantics", &a_path)?,
                    });
                }
                let data = VariantRecordData {
                    name,
                    discriminant: self.opt_identifier(node, "discriminant", path, false)?,
                    data_type: self.opt_text(node, "dataType", path)?,
                    alternatives,
                    encoding: self.opt_text(node, "encoding", path)?,
                    semantics: self.opt_text(node, "semantics", path)?,
                };
                check::variant_selectors(&data).map_err(|reason| self.invalid(path, reason))?;
                DataType::VariantRecord(data)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_encoding_is_read_from_the_xml_declaration() {
        let encoding = |text: &str| declared_encoding(text.as_bytes());
        assert_eq!(encoding("<?xml version=\"1.0\" encoding=\"UTF-8\"?><a/>").as_deref(), Some("utf-8"));
        assert_eq!(
            encoding("<?xml version='1.0' encoding = 'ISO-8859-1' standalone='yes'?><a/>").as_deref(),
            Some("iso-8859-1")
        );
        assert_eq!(encoding("<?xml version=\"1.0\"?><a/>"), None);
        assert_eq!(encoding("<a encoding=\"x\"/>"), None);
        assert_eq!(encoding("<?xml version=\"1.0\" encoding=\"UTF-8"), None);
        assert_eq!(encoding("<?xml version=\"1.0\" encoding=UTF-8?>"), None);
        assert_eq!(encoding(""), None);
    }

    #[test]
    fn decimals_follow_xs_decimal() {
        assert_eq!(parse_decimal("30.0"), Some(30.0));
        assert_eq!(parse_decimal(".5"), Some(0.5));
        assert_eq!(parse_decimal("5."), Some(5.0));
        assert_eq!(parse_decimal("+2"), Some(2.0));
        assert_eq!(parse_decimal("-2.5"), Some(-2.5));
        for bad in ["", ".", "+", "-", "1e3", "NaN", "inf", "1.2.3", "0x10", "1 2", "1,5"] {
            assert_eq!(parse_decimal(bad), None, "{bad}");
        }
    }

    #[test]
    fn decoding_selects_the_encoding_from_the_first_bytes() {
        assert_eq!(decode("d", b"\xEF\xBB\xBF<a/>").unwrap(), "<a/>");
        assert_eq!(decode("d", b"\xFF\xFE<\0a\0/\0>\0").unwrap(), "<a/>");
        assert_eq!(decode("d", b"\xFE\xFF\0<\0a\0/\0>").unwrap(), "<a/>");
        assert_eq!(decode("d", b"<\0a\0/\0>\0").unwrap(), "<a/>");
        assert_eq!(decode("d", b"\0<\0a\0/\0>").unwrap(), "<a/>");
        assert_eq!(decode("d", b"<a>\xC3\xA9</a>").unwrap(), "<a>\u{e9}</a>");
        assert_eq!(
            decode("d", b"<?xml version=\"1.0\" encoding=\"latin1\"?><a>\xE9</a>").unwrap(),
            "<?xml version=\"1.0\" encoding=\"latin1\"?><a>\u{e9}</a>"
        );
        for bad in [&b""[..], b"<a>\xE9</a>", b"\xFF\xFE<\0a", b"\xFF\xFE\0\0<\0\0\0"] {
            let error = decode("d", bad).unwrap_err();
            assert!(matches!(error, FomError::ErrorReading { .. }), "{error:?}");
        }
    }
}
