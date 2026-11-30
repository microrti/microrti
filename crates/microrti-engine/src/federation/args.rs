//! Decoding of the handle arguments of a service against the state of the federation execution.
//!
//! A handle a federate sends is opaque bytes. These helpers decode it and check that it designates
//! something; a byte string of the wrong length and a value that designates nothing both become the
//! exception the caller names, which is the one the clause of the service lists for that argument
//! (`ObjectClassNotDefined` for Publish Object Class Attributes, `InvalidObjectClassHandle` for Get
//! Object Class Name, ...). They never panic.

use std::collections::BTreeSet;

use microrti_core::{ExceptionKind, LogicalTime, RtiError, RtiResult};
use microrti_proto as proto;

use super::Federation;
use crate::convert;
use crate::handles::{
    AttributeHandle, DimensionHandle, FederateHandle, InteractionClassHandle, ObjectClassHandle,
    ObjectInstanceHandle, ParameterHandle, TransportationTypeHandle,
};

impl Federation {
    /// An object class of the FDD.
    pub(crate) fn object_class_arg(
        &self,
        value: Option<&proto::ObjectClassHandle>,
        invalid: ExceptionKind,
    ) -> RtiResult<ObjectClassHandle> {
        let class: ObjectClassHandle = convert::decode_handle(value, invalid)?;
        if self.fdd.object_class(class.into()).is_none() {
            return Err(RtiError::new(invalid, format!("no object class has the handle {class}")));
        }
        Ok(class)
    }

    /// An interaction class of the FDD.
    pub(crate) fn interaction_class_arg(
        &self,
        value: Option<&proto::InteractionClassHandle>,
        invalid: ExceptionKind,
    ) -> RtiResult<InteractionClassHandle> {
        let class: InteractionClassHandle = convert::decode_handle(value, invalid)?;
        if self.fdd.interaction_class(class.into()).is_none() {
            return Err(RtiError::new(invalid, format!("no interaction class has the handle {class}")));
        }
        Ok(class)
    }

    /// `invalid` unless the attribute is an available attribute of the object class (5.1.1 d).
    pub(crate) fn check_class_attribute(
        &self,
        class: ObjectClassHandle,
        attribute: AttributeHandle,
        invalid: ExceptionKind,
    ) -> RtiResult<()> {
        if self.fdd.class_has_attribute(class.into(), attribute.into()) {
            return Ok(());
        }
        let class_name = self.fdd.object_class_name(class.into()).unwrap_or("?");
        let message = format!("attribute handle {attribute} is not an available attribute of {class_name}");
        Err(RtiError::new(invalid, message))
    }

    /// A set of available attributes of an object class (5.1.1 k). An empty or missing set is empty.
    pub(crate) fn class_attributes_arg(
        &self,
        class: ObjectClassHandle,
        set: Option<&proto::AttributeHandleSet>,
        invalid: ExceptionKind,
    ) -> RtiResult<BTreeSet<AttributeHandle>> {
        let attributes = convert::decode_handle_set(set, invalid)?;
        for attribute in &attributes {
            self.check_class_attribute(class, *attribute, invalid)?;
        }
        Ok(attributes)
    }

    /// `invalid` unless the parameter is an available parameter of the interaction class (5.1.1 j).
    pub(crate) fn check_class_parameter(
        &self,
        class: InteractionClassHandle,
        parameter: ParameterHandle,
        invalid: ExceptionKind,
    ) -> RtiResult<()> {
        if self.fdd.class_has_parameter(class.into(), parameter.into()) {
            return Ok(());
        }
        let class_name = self.fdd.interaction_class_name(class.into()).unwrap_or("?");
        let message = format!("parameter handle {parameter} is not an available parameter of {class_name}");
        Err(RtiError::new(invalid, message))
    }

    /// An attribute of the FDD, of whatever object class.
    pub(crate) fn attribute_arg(
        &self,
        value: Option<&proto::AttributeHandle>,
        invalid: ExceptionKind,
    ) -> RtiResult<AttributeHandle> {
        let attribute: AttributeHandle = convert::decode_handle(value, invalid)?;
        if self.fdd.attribute(attribute.into()).is_none() {
            return Err(RtiError::new(invalid, format!("no attribute has the handle {attribute}")));
        }
        Ok(attribute)
    }

    /// A parameter of the FDD, of whatever interaction class.
    pub(crate) fn parameter_arg(
        &self,
        value: Option<&proto::ParameterHandle>,
        invalid: ExceptionKind,
    ) -> RtiResult<ParameterHandle> {
        let parameter: ParameterHandle = convert::decode_handle(value, invalid)?;
        if self.fdd.parameter(parameter.into()).is_none() {
            return Err(RtiError::new(invalid, format!("no parameter has the handle {parameter}")));
        }
        Ok(parameter)
    }

    /// A dimension of the FDD.
    pub(crate) fn dimension_arg(
        &self,
        value: Option<&proto::DimensionHandle>,
        invalid: ExceptionKind,
    ) -> RtiResult<DimensionHandle> {
        let dimension: DimensionHandle = convert::decode_handle(value, invalid)?;
        if self.fdd.dimension(dimension.into()).is_none() {
            return Err(RtiError::new(invalid, format!("no dimension has the handle {dimension}")));
        }
        Ok(dimension)
    }

    /// A transportation type of the FDD.
    pub(crate) fn transportation_type_arg(
        &self,
        value: Option<&proto::TransportationTypeHandle>,
        invalid: ExceptionKind,
    ) -> RtiResult<TransportationTypeHandle> {
        let transportation: TransportationTypeHandle = convert::decode_handle(value, invalid)?;
        if self.fdd.transportation(transportation.into()).is_none() {
            let message = format!("no transportation type has the handle {transportation}");
            return Err(RtiError::new(invalid, message));
        }
        Ok(transportation)
    }

    /// A federate handle this federation execution has assigned; the federate may have resigned.
    pub(crate) fn assigned_federate_arg(
        &self,
        value: Option<&proto::FederateHandle>,
        invalid: ExceptionKind,
    ) -> RtiResult<FederateHandle> {
        let federate: FederateHandle = convert::decode_handle(value, invalid)?;
        if !self.federate_handle_was_assigned(federate) {
            let message = format!("the federation execution never assigned the federate handle {federate}");
            return Err(RtiError::new(invalid, message));
        }
        Ok(federate)
    }

    /// An object instance handle this federation execution has assigned; the instance may be deleted.
    pub(crate) fn assigned_object_instance_arg(
        &self,
        value: Option<&proto::ObjectInstanceHandle>,
        invalid: ExceptionKind,
    ) -> RtiResult<ObjectInstanceHandle> {
        let instance: ObjectInstanceHandle = convert::decode_handle(value, invalid)?;
        if !self.objects.was_assigned(instance) {
            let message =
                format!("the federation execution never assigned the object instance handle {instance}");
            return Err(RtiError::new(invalid, message));
        }
        Ok(instance)
    }

    /// An object instance the federate knows, with its known class there: `ObjectInstanceNotKnown` for
    /// a malformed handle, an instance that does not exist and an instance the federate does not know.
    pub(crate) fn known_object_instance_arg(
        &self,
        federate: FederateHandle,
        value: Option<&proto::ObjectInstanceHandle>,
    ) -> RtiResult<(ObjectInstanceHandle, ObjectClassHandle)> {
        let instance: ObjectInstanceHandle =
            convert::decode_handle(value, ExceptionKind::ObjectInstanceNotKnown)?;
        match self.known_class(federate, instance) {
            Some(class) => Ok((instance, class)),
            None => Err(RtiError::new(
                ExceptionKind::ObjectInstanceNotKnown,
                format!("the federate does not know an object instance with the handle {instance}"),
            )),
        }
    }

    /// The timestamp of a message a federate sends: a value of the time representation of the
    /// federation execution that satisfies the constraints of clause 8, else `InvalidLogicalTime`.
    pub(crate) fn timestamp_arg(
        &self,
        sender: FederateHandle,
        value: Option<&proto::LogicalTime>,
    ) -> RtiResult<LogicalTime> {
        let timestamp = convert::decode_time(self.time_kind, value)?;
        self.check_timestamp(sender, timestamp)?;
        Ok(timestamp)
    }
}
