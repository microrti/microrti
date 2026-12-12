//! The standard MIM as loaded by `Fdd::with_standard_mim` (4.1.4, Annex G).

use crate::common;

use microrti_fom::*;

#[test]
fn standard_mim_has_the_expected_tables() {
    let fdd = Fdd::with_standard_mim();
    assert_eq!(fdd.object_classes().len(), 4);
    assert_eq!(fdd.interaction_classes().len(), 93);
    assert_eq!(fdd.dimensions().len(), 5);
    assert_eq!(fdd.transportations().len(), 2);
    assert!(fdd.update_rates().is_empty());
    assert_eq!(fdd.time(), &TimeTypes::default());

    assert_eq!(fdd.modules().len(), 1);
    let mim = fdd.mim().expect("the MIM is loaded");
    assert!(mim.is_mim);
    assert_eq!(mim.designator, "HLAstandardMIM");
    assert_eq!(mim.content, STANDARD_MIM_XML);
    assert_eq!(fdd.mim_designator(), STANDARD_MIM_DESIGNATOR);
    assert!(fdd.contributing_module_designators().is_empty());
    assert_eq!(Fdd::standard_mim_module().designator(), "HLAstandardMIM");
}

#[test]
fn ids_are_table_indices() {
    let fdd = Fdd::with_standard_mim();
    for (index, class) in fdd.object_classes().iter().enumerate() {
        assert_eq!(class.id.index(), index);
        assert_eq!(fdd.object_class(class.id).map(|c| &c.qualified_name), Some(&class.qualified_name));
    }
    for (index, attribute) in fdd.attributes().iter().enumerate() {
        assert_eq!(attribute.id, AttributeId(index as u32));
    }
    for (index, class) in fdd.interaction_classes().iter().enumerate() {
        assert_eq!(class.id.index(), index);
    }
    for (index, parameter) in fdd.parameters().iter().enumerate() {
        assert_eq!(parameter.id.index(), index);
    }
    for (index, dimension) in fdd.dimensions().iter().enumerate() {
        assert_eq!(dimension.id.index(), index);
    }
    for (index, transportation) in fdd.transportations().iter().enumerate() {
        assert_eq!(transportation.id.index(), index);
    }
    assert_eq!(u32::from(ObjectClassId::from(7)), 7);
    assert_eq!(ObjectClassId(7).to_string(), "7");
    assert!(fdd.object_class(ObjectClassId(4)).is_none());
    assert!(fdd.interaction_class(InteractionClassId(93)).is_none());
    assert!(fdd.attribute(AttributeId(u32::MAX)).is_none());
}

#[test]
fn roots_come_first() {
    let fdd = Fdd::with_standard_mim();
    assert_eq!(fdd.object_root(), ObjectClassId(0));
    assert_eq!(fdd.object_class_name(fdd.object_root()), Some("HLAobjectRoot"));
    assert_eq!(fdd.object_class_parent(fdd.object_root()), None);
    assert_eq!(fdd.interaction_root(), InteractionClassId(0));
    assert_eq!(fdd.interaction_class_name(fdd.interaction_root()), Some("HLAinteractionRoot"));
    let root = fdd.interaction_class(fdd.interaction_root()).unwrap();
    assert_eq!(fdd.transportation_name(root.transportation), Some("HLAreliable"));
    assert_eq!(root.order, OrderType::TimeStamp);
}

#[test]
fn object_class_names_follow_10_1_1() {
    let fdd = Fdd::with_standard_mim();
    let federate = fdd.object_class_by_name("HLAobjectRoot.HLAmanager.HLAfederate").expect("qualified name");
    assert_eq!(fdd.object_class_by_name("HLAmanager.HLAfederate"), Some(federate));
    assert_eq!(fdd.object_class_name(federate), Some("HLAobjectRoot.HLAmanager.HLAfederate"));
    assert_eq!(fdd.object_class(federate).unwrap().name, "HLAfederate");
    assert_eq!(fdd.object_class_by_name("HLAobjectRoot"), Some(fdd.object_root()));

    // Superclass names may not be left out, names are case sensitive.
    assert_eq!(fdd.object_class_by_name("HLAfederate"), None);
    assert_eq!(fdd.object_class_by_name("HLAobjectRoot.HLAfederate"), None);
    assert_eq!(fdd.object_class_by_name("hlamanager.hlafederate"), None);
    assert_eq!(fdd.object_class_by_name(""), None);
    assert_eq!(fdd.object_class_by_name("."), None);
    assert_eq!(fdd.object_class_by_name("HLAobjectRoot."), None);
    assert_eq!(fdd.object_class_by_name("HLAinteractionRoot"), None);
}

#[test]
fn mom_leaf_names_repeat_and_resolve_exactly() {
    let fdd = Fdd::with_standard_mim();
    let federate = fdd
        .interaction_class_by_name("HLAinteractionRoot.HLAmanager.HLAfederate.HLAadjust.HLAsetSwitches")
        .expect("federate level HLAsetSwitches");
    let federation = fdd
        .interaction_class_by_name("HLAinteractionRoot.HLAmanager.HLAfederation.HLAadjust.HLAsetSwitches")
        .expect("federation level HLAsetSwitches");
    assert_ne!(federate, federation);
    assert_eq!(
        fdd.interaction_class_by_name("HLAmanager.HLAfederate.HLAadjust.HLAsetSwitches"),
        Some(federate)
    );
    assert_eq!(
        fdd.interaction_class_by_name("HLAmanager.HLAfederation.HLAadjust.HLAsetSwitches"),
        Some(federation)
    );
    assert_eq!(
        fdd.interaction_class_name(federation),
        Some("HLAinteractionRoot.HLAmanager.HLAfederation.HLAadjust.HLAsetSwitches")
    );
    let same_leaf = fdd.interaction_classes().iter().filter(|class| class.name == "HLAsetSwitches").count();
    assert_eq!(same_leaf, 2);
    assert_eq!(fdd.interaction_class_by_name("HLAsetSwitches"), None);
    assert_eq!(fdd.interaction_class_by_name("HLAadjust.HLAsetSwitches"), None);
    assert_eq!(fdd.interaction_class_by_name("HLAmanager.HLAfederate.HLAadjust.hlasetswitches"), None);

    // HLAadjust, HLArequest and HLAreport exist under both HLAfederate and HLAfederation.
    for group in ["HLAadjust", "HLArequest", "HLAreport"] {
        let a = fdd.interaction_class_by_name(&format!("HLAmanager.HLAfederate.{group}")).unwrap();
        let b = fdd.interaction_class_by_name(&format!("HLAmanager.HLAfederation.{group}")).unwrap();
        assert_ne!(a, b, "{group}");
    }
}

#[test]
fn attributes_are_inherited_with_one_id() {
    let fdd = Fdd::with_standard_mim();
    let root = fdd.object_root();
    let manager = fdd.object_class_by_name("HLAmanager").unwrap();
    let federate = fdd.object_class_by_name("HLAmanager.HLAfederate").unwrap();
    let federation = fdd.object_class_by_name("HLAmanager.HLAfederation").unwrap();

    let privilege = fdd.attribute_by_name(root, "HLAprivilegeToDeleteObject").expect("root attribute");
    assert_eq!(fdd.attribute_by_name(federate, "HLAprivilegeToDeleteObject"), Some(privilege));
    assert_eq!(fdd.attribute_by_name(manager, "HLAprivilegeToDeleteObject"), Some(privilege));
    assert_eq!(fdd.attribute_name(privilege), Some("HLAprivilegeToDeleteObject"));
    let attribute = fdd.attribute(privilege).unwrap();
    assert_eq!(attribute.declaring_class, root);
    assert_eq!(attribute.data_type.as_deref(), Some("HLAtoken"));
    assert_eq!(attribute.order, OrderType::TimeStamp);
    assert_eq!(fdd.transportation_name(attribute.transportation), Some("HLAreliable"));
    assert_eq!(attribute.ownership, Some(Ownership::DivestAcquire));
    assert_eq!(attribute.update_type, Some(UpdateType::Static));
    assert_eq!(attribute.value_required, Some(false));

    assert_eq!(fdd.object_class(root).unwrap().declared_attributes.len(), 1);
    assert_eq!(fdd.object_class(federate).unwrap().declared_attributes.len(), 42);
    assert_eq!(fdd.attributes_of(federate).len(), 43);
    assert_eq!(fdd.attributes_of(federate)[0], privilege, "inherited attributes come first");
    assert_eq!(fdd.object_class(federation).unwrap().declared_attributes.len(), 16);
    assert_eq!(fdd.attributes_of(federation).len(), 17);
    assert_eq!(fdd.attributes().len(), 59);

    let handle = fdd.attribute_by_name(federate, "HLAfederateHandle").expect("federate attribute");
    assert_eq!(fdd.attribute(handle).unwrap().declaring_class, federate);
    assert!(fdd.class_has_attribute(federate, handle));
    assert!(!fdd.class_has_attribute(federation, handle));
    assert!(!fdd.class_has_attribute(manager, handle));
    assert!(fdd.class_has_attribute(federation, privilege));
    assert_eq!(fdd.attribute_by_name(federation, "HLAfederateHandle"), None);
    assert_eq!(fdd.attribute_by_name(federate, "hlafederatehandle"), None);
    assert_eq!(fdd.attribute_by_name(ObjectClassId(99), "HLAfederateHandle"), None);
    assert!(fdd.attributes_of(ObjectClassId(99)).is_empty());
}

#[test]
fn class_hierarchy_queries() {
    let fdd = Fdd::with_standard_mim();
    let root = fdd.object_root();
    let manager = fdd.object_class_by_name("HLAmanager").unwrap();
    let federate = fdd.object_class_by_name("HLAmanager.HLAfederate").unwrap();
    let federation = fdd.object_class_by_name("HLAmanager.HLAfederation").unwrap();

    assert_eq!(fdd.object_class_parent(federate), Some(manager));
    assert_eq!(fdd.object_class_parent(manager), Some(root));
    assert_eq!(fdd.object_class_children(manager), &[federate, federation]);
    assert_eq!(fdd.object_class_children(root), &[manager]);
    assert!(fdd.object_class_children(federate).is_empty());

    assert!(fdd.is_object_subclass_of(federate, manager));
    assert!(fdd.is_object_subclass_of(federate, root));
    assert!(!fdd.is_object_subclass_of(federate, federation));
    assert!(!fdd.is_object_subclass_of(manager, federate));
    assert!(!fdd.is_object_subclass_of(federate, federate));
    assert!(fdd.is_object_class_or_subclass(federate, federate));
    assert!(fdd.is_object_class_or_subclass(federation, root));
    assert!(!fdd.is_object_class_or_subclass(root, federation));
    assert!(!fdd.is_object_class_or_subclass(ObjectClassId(77), root));

    let i_root = fdd.interaction_root();
    let i_federate = fdd.interaction_class_by_name("HLAmanager.HLAfederate").unwrap();
    let i_adjust = fdd.interaction_class_by_name("HLAmanager.HLAfederate.HLAadjust").unwrap();
    let i_timing = fdd.interaction_class_by_name("HLAmanager.HLAfederate.HLAadjust.HLAsetTiming").unwrap();
    let i_federation = fdd.interaction_class_by_name("HLAmanager.HLAfederation").unwrap();
    assert_eq!(fdd.interaction_class_parent(i_timing), Some(i_adjust));
    assert!(fdd.interaction_class_children(i_adjust).contains(&i_timing));
    assert!(fdd.is_interaction_subclass_of(i_timing, i_federate));
    assert!(fdd.is_interaction_subclass_of(i_timing, i_root));
    assert!(!fdd.is_interaction_subclass_of(i_timing, i_federation));
    assert!(!fdd.is_interaction_subclass_of(i_timing, i_timing));
    assert!(fdd.is_interaction_class_or_subclass(i_timing, i_timing));

    // Every class is a subclass of the root, and only descendants pass the test.
    for class in fdd.interaction_classes() {
        assert!(fdd.is_interaction_class_or_subclass(class.id, i_root));
        let mut cursor = class.parent;
        let mut ancestors = vec![class.id];
        while let Some(parent) = cursor {
            ancestors.push(parent);
            cursor = fdd.interaction_class_parent(parent);
        }
        for other in fdd.interaction_classes() {
            assert_eq!(
                fdd.is_interaction_class_or_subclass(class.id, other.id),
                ancestors.contains(&other.id),
                "{} vs {}",
                class.qualified_name,
                other.qualified_name
            );
        }
    }
}

#[test]
fn parameters_are_inherited_with_one_id() {
    let fdd = Fdd::with_standard_mim();
    let federate = fdd.interaction_class_by_name("HLAmanager.HLAfederate").unwrap();
    let timing = fdd.interaction_class_by_name("HLAmanager.HLAfederate.HLAadjust.HLAsetTiming").unwrap();
    let federation = fdd.interaction_class_by_name("HLAmanager.HLAfederation").unwrap();

    let who = fdd.parameter_by_name(federate, "HLAfederate").expect("declared parameter");
    assert_eq!(fdd.parameter_by_name(timing, "HLAfederate"), Some(who));
    assert_eq!(fdd.parameter(who).unwrap().declaring_class, federate);
    assert_eq!(fdd.parameter(who).unwrap().data_type.as_deref(), Some("HLAfederateReference"));
    assert_eq!(fdd.parameter_name(who), Some("HLAfederate"));
    let period = fdd.parameter_by_name(timing, "HLAreportPeriod").expect("own parameter");
    assert_eq!(fdd.parameter(period).unwrap().declaring_class, timing);
    assert_eq!(fdd.parameters_of(timing), &[who, period]);
    assert!(fdd.class_has_parameter(timing, who));
    assert!(fdd.class_has_parameter(timing, period));
    assert!(!fdd.class_has_parameter(federate, period));
    assert!(!fdd.class_has_parameter(federation, who));
    assert_eq!(fdd.parameter_by_name(federation, "HLAfederate"), None);
    assert_eq!(fdd.parameter_by_name(federate, "HLAreportPeriod"), None);
    assert!(fdd.parameters_of(fdd.interaction_root()).is_empty());
}

#[test]
fn dimensions_and_available_dimensions() {
    let fdd = Fdd::with_standard_mim();
    let names: Vec<&str> = fdd.dimensions().iter().map(|d| d.name.as_str()).collect();
    assert_eq!(
        names,
        ["HLAfederate", "HLAserviceGroup", "HLAobjectClass", "HLAinteractionClass", "HLAobjectInstance"]
    );
    let federate_dimension = fdd.dimension_by_name("HLAfederate").unwrap();
    let service_group = fdd.dimension_by_name("HLAserviceGroup").unwrap();
    assert_eq!(fdd.dimension_name(service_group), Some("HLAserviceGroup"));
    assert_eq!(fdd.dimension_upper_bound(service_group), Some(7));
    assert_eq!(fdd.dimension_upper_bound(federate_dimension), None, "the MIM leaves this bound to the RTI");
    assert_eq!(fdd.dimension(service_group).unwrap().value, Some(DimensionDefault::Excluded));
    assert_eq!(fdd.dimension(service_group).unwrap().input_data_types, ["HLAnormalizedServiceGroup"]);
    assert_eq!(fdd.dimension_by_name("hlafederate"), None);
    assert_eq!(fdd.dimension_name(DimensionId(5)), None);

    let federate = fdd.object_class_by_name("HLAmanager.HLAfederate").unwrap();
    let federation = fdd.object_class_by_name("HLAmanager.HLAfederation").unwrap();
    assert!(fdd.object_class_dimensions(federate).unwrap().contains(&federate_dimension));
    assert!(fdd.object_class_dimensions(federation).unwrap().is_empty());
    assert!(fdd.object_class_dimensions(fdd.object_root()).unwrap().is_empty());
    assert!(fdd.object_class_dimensions(ObjectClassId(50)).is_none());

    // Available dimensions of a class include those of its superclasses.
    let mut classes_with_dimensions = 0;
    for class in fdd.interaction_classes() {
        if !class.dimensions.is_empty() {
            classes_with_dimensions += 1;
        }
        assert!(class.declared_dimensions.iter().all(|d| class.dimensions.contains(d)));
        if let Some(parent) = class.parent {
            let inherited = fdd.interaction_class_dimensions(parent).unwrap();
            assert!(inherited.is_subset(&class.dimensions), "{}", class.qualified_name);
        }
    }
    assert!(classes_with_dimensions > 0);
    assert!(fdd.interaction_class_dimensions(InteractionClassId(500)).is_none());
}

#[test]
fn transportations_switch_defaults_and_data_types() {
    let fdd = Fdd::with_standard_mim();
    let reliable = fdd.transportation_by_name("HLAreliable").unwrap();
    let best_effort = fdd.transportation_by_name("HLAbestEffort").unwrap();
    assert_eq!((reliable, best_effort), (TransportationId(0), TransportationId(1)));
    assert!(fdd.transportation(reliable).unwrap().reliable);
    assert!(!fdd.transportation(best_effort).unwrap().reliable);
    assert_eq!(fdd.transportation_name(best_effort), Some("HLAbestEffort"));
    assert_eq!(fdd.transportation_by_name("HLAunreliable"), None);
    assert_eq!(fdd.transportation_name(TransportationId(2)), None);

    assert_eq!(fdd.switches(), &Switches::default());
    assert!(!fdd.switches_final());
    for &switch in Switch::ALL {
        assert!(!fdd.is_switch_specified(switch));
    }
    assert_eq!(Switch::ALL.len(), 14);
    // IEEE 1516.2-2025 4.13.3: an unspecified Automatic Resign Action defaults to
    // CancelThenDeleteThenDivest, every other switch to disabled.
    assert_eq!(
        fdd.switches().get(Switch::AutomaticResignAction),
        SwitchValue::ResignAction(ResignAction::CancelThenDeleteThenDivest)
    );

    assert!(matches!(fdd.data_type("HLAboolean"), Some(DataType::Enumerated(_))));
    assert!(matches!(fdd.data_type("HLAinteger64Time"), Some(DataType::Simple(_))));
    assert!(matches!(fdd.data_type("HLAinteger32BE"), Some(DataType::Basic(_))));
    assert!(matches!(fdd.data_type("HLAunicodeString"), Some(DataType::Array(_))));
    assert!(matches!(fdd.data_type("HLAsyncPointFederate"), Some(DataType::FixedRecord(_))));
    match fdd.data_type("HLAfederateReference") {
        Some(DataType::Reference(reference)) => {
            assert_eq!(reference.representation, "HLAfederateHandle");
            assert_eq!(reference.reference_class, "HLAobjectRoot.HLAmanager.HLAfederate");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(fdd.data_type("NoSuchType").is_none());
    assert_eq!(fdd.data_types().iter().filter(|t| t.name() == "HLAboolean").count(), 1);

    assert_eq!(OrderType::from_name("TimeStamp"), Some(OrderType::TimeStamp));
    assert_eq!(OrderType::Receive.name(), "Receive");
    assert_eq!(OrderType::from_name("timestamp"), None);
}

#[test]
fn loading_the_mim_is_deterministic() {
    let a = Fdd::with_standard_mim();
    let b = Fdd::with_standard_mim();
    assert_eq!(a, b);
    // The same document loaded as a user MIM gives exactly the same ids.
    let user = Fdd::with_mim(parse_module("MyMIM.xml", STANDARD_MIM_XML).unwrap()).unwrap();
    assert_eq!(user.object_classes(), a.object_classes());
    assert_eq!(user.attributes(), a.attributes());
    assert_eq!(user.interaction_classes(), a.interaction_classes());
    assert_eq!(user.parameters(), a.parameters());
    assert_eq!(user.dimensions(), a.dimensions());
    assert_eq!(user.transportations(), a.transportations());
    assert_eq!(user.data_types(), a.data_types());
    assert_eq!(user.mim_designator(), "MyMIM.xml");
    common::assert_same_tables(&user, &a);
}
