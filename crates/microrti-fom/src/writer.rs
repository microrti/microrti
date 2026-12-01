//! Writing the current FDD as one OMT XML document (MOM attribute `HLAcurrentFDD`, 4.1.4.2).

use crate::fdd::*;
use crate::ids::*;
use crate::model::*;

/// Reference type of the modules a merged object model was composed from (1516.2 4.1.2).
pub(crate) const COMPOSED_FROM: &str = "Composed From";

struct Writer {
    out: String,
    depth: usize,
}

fn escape_into(out: &mut String, text: &str, attribute: bool) {
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            '"' if attribute => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
}

impl Writer {
    fn indent(&mut self) {
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
    }

    fn open(&mut self, name: &str) {
        self.indent();
        self.out.push('<');
        self.out.push_str(name);
        self.out.push_str(">\n");
        self.depth += 1;
    }

    fn close(&mut self, name: &str) {
        self.depth = self.depth.saturating_sub(1);
        self.indent();
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push_str(">\n");
    }

    fn leaf(&mut self, name: &str, text: &str) {
        self.indent();
        self.out.push('<');
        self.out.push_str(name);
        if text.is_empty() {
            self.out.push_str("/>\n");
            return;
        }
        self.out.push('>');
        escape_into(&mut self.out, text, false);
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push_str(">\n");
    }

    fn opt_leaf<T: AsRef<str>>(&mut self, name: &str, text: &Option<T>) {
        if let Some(text) = text {
            self.leaf(name, text.as_ref());
        }
    }

    fn empty_with_attribute(&mut self, name: &str, attribute: &str, value: &str) {
        self.indent();
        self.out.push('<');
        self.out.push_str(name);
        self.out.push(' ');
        self.out.push_str(attribute);
        self.out.push_str("=\"");
        escape_into(&mut self.out, value, true);
        self.out.push_str("\"/>\n");
    }
}

impl Fdd {
    /// Writes the current FDD as a single OMT XML document in the 2025 namespace.
    ///
    /// The document holds the class trees with attributes, parameters, directed interactions and class
    /// dimensions, the dimension, transportation type and update rate tables, the complete switches
    /// table, the logical time data types and all data types. Its identification table only references
    /// the loaded modules, MIM first, as "Composed From" (1516.2 C.1).
    /// [`parse_module`](crate::parse_module) reads it back; merging it into a fresh FDD reproduces the
    /// same tables (ids may differ, because the document lists classes in tree order).
    pub fn to_xml(&self) -> String {
        let mut writer = Writer { out: String::with_capacity(64 * 1024), depth: 0 };
        writer.out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        writer.out.push_str("<objectModel xmlns=\"");
        writer.out.push_str(NAMESPACE_2025);
        writer.out.push_str("\">\n");
        writer.depth = 1;

        // The identification table of a merge result references every module it was composed from and
        // leaves everything else to the developer (1516.2 table 56, C.1; reference type of 4.1.2). The
        // module is named by its designator (1516.1 4.1.4.2).
        writer.open("modelIdentification");
        for module in &self.modules {
            writer.open("reference");
            writer.leaf("type", COMPOSED_FROM);
            writer.leaf("identification", &module.designator);
            writer.close("reference");
        }
        writer.close("modelIdentification");

        if !self.object_classes.is_empty() {
            writer.open("objects");
            self.write_object_class(&mut writer, self.object_root());
            writer.close("objects");
        }
        if !self.interaction_classes.is_empty() {
            writer.open("interactions");
            self.write_interaction_class(&mut writer, self.interaction_root());
            writer.close("interactions");
        }

        writer.open("dimensions");
        for dimension in &self.dimensions {
            writer.open("dimension");
            writer.leaf("name", &dimension.name);
            writer.open("inputDataTypes");
            for data_type in &dimension.input_data_types {
                writer.leaf("dataType", data_type);
            }
            writer.close("inputDataTypes");
            writer.leaf("inputDataDescription", dimension.input_data_description.as_deref().unwrap_or(""));
            if let Some(upper_bound) = dimension.upper_bound {
                writer.leaf("upperBound", &upper_bound.to_string());
            }
            writer.leaf("normalization", dimension.normalization.as_deref().unwrap_or(""));
            writer.leaf("outputDataSemantics", dimension.output_data_semantics.as_deref().unwrap_or(""));
            if let Some(value) = dimension.value {
                writer.leaf("value", &value.to_string());
            }
            writer.close("dimension");
        }
        writer.close("dimensions");

        if self.time.logical_time.is_some() || self.time.logical_time_interval.is_some() {
            writer.open("time");
            if let Some(data_type) = &self.time.logical_time {
                writer.open("logicalTime");
                writer.leaf("dataType", data_type);
                writer.close("logicalTime");
            }
            if let Some(data_type) = &self.time.logical_time_interval {
                writer.open("logicalTimeInterval");
                writer.leaf("dataType", data_type);
                writer.close("logicalTimeInterval");
            }
            writer.close("time");
        }

        writer.open("transportations");
        for transportation in &self.transportations {
            writer.open("transportation");
            writer.leaf("name", &transportation.name);
            writer.leaf("reliable", if transportation.reliable { "Yes" } else { "No" });
            writer.opt_leaf("semantics", &transportation.semantics);
            writer.close("transportation");
        }
        writer.close("transportations");

        writer.open("switches");
        for &switch in Switch::ALL {
            match self.switches.get(switch) {
                SwitchValue::Enabled(enabled) => {
                    writer.empty_with_attribute(
                        switch.name(),
                        "isEnabled",
                        if enabled { "true" } else { "false" },
                    );
                }
                SwitchValue::ResignAction(action) => {
                    writer.empty_with_attribute(switch.name(), "resignAction", action.name());
                }
            }
        }
        writer.close("switches");

        writer.open("updateRates");
        for rate in &self.update_rates {
            writer.open("updateRate");
            writer.leaf("name", &rate.name);
            writer.leaf("rate", &format_decimal(rate.rate));
            writer.opt_leaf("semantics", &rate.semantics);
            writer.close("updateRate");
        }
        writer.close("updateRates");

        writer.open("dataTypes");
        for &kind in DataTypeKind::ALL {
            writer.open(kind.table_element());
            for data_type in self.data_types.iter().filter(|data_type| data_type.kind() == kind) {
                write_data_type(&mut writer, data_type);
            }
            writer.close(kind.table_element());
        }
        writer.close("dataTypes");

        writer.depth = 0;
        writer.out.push_str("</objectModel>\n");
        writer.out
    }

    fn write_object_class(&self, writer: &mut Writer, id: ObjectClassId) {
        let Some(class) = self.object_class(id) else {
            return;
        };
        writer.open("objectClass");
        writer.leaf("name", &class.name);
        writer.leaf("sharing", class.sharing.name());
        for directed in &class.declared_directed_interactions {
            writer.open("directedInteraction");
            writer.leaf("name", self.interaction_class_name(directed.interaction_class).unwrap_or(""));
            // A sharing no module gave stays unspecified when read back.
            if !self.unspecified_sharing.contains(&SharingSlot::Directed(id, directed.interaction_class)) {
                writer.leaf("sharing", directed.sharing.name());
            }
            writer.close("directedInteraction");
        }
        self.write_class_dimensions(writer, &class.declared_dimensions);
        writer.opt_leaf("semantics", &class.semantics);
        for &attribute in &class.declared_attributes {
            let Some(attribute) = self.attribute(attribute) else {
                continue;
            };
            writer.open("attribute");
            writer.leaf("name", &attribute.name);
            writer.opt_leaf("dataType", &attribute.data_type);
            writer.opt_leaf("updateType", &attribute.update_type.map(UpdateType::name));
            writer.opt_leaf("updateCondition", &attribute.update_condition);
            writer.opt_leaf(
                "valueRequired",
                &attribute.value_required.map(|v| if v { "true" } else { "false" }),
            );
            writer.opt_leaf("ownership", &attribute.ownership.map(Ownership::name));
            writer.opt_leaf("sharing", &attribute.sharing.map(Sharing::name));
            writer.leaf("transportation", self.transportation_name(attribute.transportation).unwrap_or(""));
            writer.leaf("order", attribute.order.name());
            writer.opt_leaf("semantics", &attribute.semantics);
            writer.close("attribute");
        }
        for &child in &class.children {
            self.write_object_class(writer, child);
        }
        writer.close("objectClass");
    }

    fn write_interaction_class(&self, writer: &mut Writer, id: InteractionClassId) {
        let Some(class) = self.interaction_class(id) else {
            return;
        };
        writer.open("interactionClass");
        writer.leaf("name", &class.name);
        if !self.unspecified_sharing.contains(&SharingSlot::Interaction(id)) {
            writer.leaf("sharing", class.sharing.name());
        }
        self.write_class_dimensions(writer, &class.declared_dimensions);
        writer.leaf("transportation", self.transportation_name(class.transportation).unwrap_or(""));
        writer.leaf("order", class.order.name());
        writer.opt_leaf("semantics", &class.semantics);
        for &parameter in &class.declared_parameters {
            let Some(parameter) = self.parameter(parameter) else {
                continue;
            };
            writer.open("parameter");
            writer.leaf("name", &parameter.name);
            writer.opt_leaf("dataType", &parameter.data_type);
            writer.opt_leaf("semantics", &parameter.semantics);
            writer.close("parameter");
        }
        for &child in &class.children {
            self.write_interaction_class(writer, child);
        }
        writer.close("interactionClass");
    }

    fn write_class_dimensions(&self, writer: &mut Writer, dimensions: &[DimensionId]) {
        if dimensions.is_empty() {
            return;
        }
        writer.open("dimensions");
        for &dimension in dimensions {
            writer.leaf("dimension", self.dimension_name(dimension).unwrap_or(""));
        }
        writer.close("dimensions");
    }
}

/// Writes a rate as an `xs:decimal` (no exponent).
fn format_decimal(value: f64) -> String {
    let text = format!("{value}");
    if text.contains(['e', 'E']) { format!("{value:.12}") } else { text }
}

fn write_data_type(writer: &mut Writer, data_type: &DataType) {
    let element = data_type.kind().entry_element();
    writer.open(element);
    writer.leaf("name", data_type.name());
    match data_type {
        DataType::Basic(basic) => {
            if let Some(size) = basic.size {
                writer.leaf("size", &size.to_string());
            }
            writer.opt_leaf("interpretation", &basic.interpretation);
            writer.opt_leaf("endian", &basic.endian.map(Endian::name));
            writer.opt_leaf("encoding", &basic.encoding);
        }
        DataType::Simple(simple) => {
            writer.opt_leaf("representation", &simple.representation);
            writer.opt_leaf("units", &simple.units);
            writer.opt_leaf("resolution", &simple.resolution);
            writer.opt_leaf("accuracy", &simple.accuracy);
            writer.opt_leaf("semantics", &simple.semantics);
        }
        DataType::Reference(reference) => {
            writer.leaf("representation", &reference.representation);
            writer.leaf("referenceClass", &reference.reference_class);
            writer.leaf("referencedAttribute", &reference.referenced_attribute);
            writer.opt_leaf("semantics", &reference.semantics);
        }
        DataType::Enumerated(enumerated) => {
            writer.opt_leaf("representation", &enumerated.representation);
            writer.opt_leaf("semantics", &enumerated.semantics);
            for enumerator in &enumerated.enumerators {
                writer.open("enumerator");
                writer.leaf("name", &enumerator.name);
                for value in &enumerator.values {
                    writer.leaf("value", value);
                }
                writer.close("enumerator");
            }
        }
        DataType::Array(array) => {
            writer.opt_leaf("dataType", &array.data_type);
            writer.opt_leaf("cardinality", &array.cardinality);
            writer.opt_leaf("encoding", &array.encoding);
            writer.opt_leaf("semantics", &array.semantics);
        }
        DataType::FixedRecord(record) => {
            writer.opt_leaf("encoding", &record.encoding);
            writer.opt_leaf("semantics", &record.semantics);
            for field in &record.fields {
                writer.open("field");
                writer.leaf("name", &field.name);
                writer.opt_leaf("dataType", &field.data_type);
                writer.opt_leaf("semantics", &field.semantics);
                writer.close("field");
            }
        }
        DataType::VariantRecord(variant) => {
            writer.opt_leaf("discriminant", &variant.discriminant);
            writer.opt_leaf("dataType", &variant.data_type);
            for alternative in &variant.alternatives {
                writer.open("alternative");
                writer.opt_leaf("enumerator", &alternative.enumerator);
                writer.opt_leaf("name", &alternative.name);
                writer.opt_leaf("dataType", &alternative.data_type);
                writer.opt_leaf("semantics", &alternative.semantics);
                writer.close("alternative");
            }
            writer.opt_leaf("encoding", &variant.encoding);
            writer.opt_leaf("semantics", &variant.semantics);
        }
    }
    writer.close(element);
}
