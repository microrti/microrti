//! The Restaurant sample FOM and its extension module merged on the standard MIM.

use crate::common;

use common::*;
use microrti_fom::*;

/// Names of all ids, to check that ids never change.
fn id_snapshot(fdd: &Fdd) -> Vec<String> {
    let mut names = Vec::new();
    names.extend(fdd.object_classes().iter().map(|c| format!("O{} {}", c.id, c.qualified_name)));
    names.extend(fdd.attributes().iter().map(|a| format!("A{} {} of {}", a.id, a.name, a.declaring_class)));
    names.extend(fdd.interaction_classes().iter().map(|c| format!("I{} {}", c.id, c.qualified_name)));
    names.extend(fdd.parameters().iter().map(|p| format!("P{} {} of {}", p.id, p.name, p.declaring_class)));
    names.extend(fdd.dimensions().iter().map(|d| format!("D{} {}", d.id, d.name)));
    names.extend(fdd.transportations().iter().map(|t| format!("T{} {}", t.id, t.name)));
    names.extend(fdd.update_rates().iter().map(|r| format!("U{} {}", r.id, r.name)));
    names
}

fn assert_ids_kept(before: &[String], after: &Fdd) {
    let after = id_snapshot(after);
    for entry in before {
        assert!(after.contains(entry), "id changed or disappeared: {entry}");
    }
}

#[test]
fn restaurant_fom_merges_on_the_mim() {
    let mim = Fdd::with_standard_mim();
    let before = id_snapshot(&mim);
    let mut fdd = mim.clone();
    let report = fdd.merge(&[restaurant()]).expect("merge");
    assert_eq!(report.modules.len(), 1);
    assert!(report.modules[0].contributed);
    assert!(!report.modules[0].already_loaded);
    assert_eq!(report.contributing_designators(), ["RestaurantFOMmodule-2025.xml"]);
    assert_ids_kept(&before, &fdd);

    // Modules: the MIM and the Restaurant FOM, with their raw content.
    assert_eq!(fdd.modules().len(), 2);
    let loaded = fdd.module("RestaurantFOMmodule-2025.xml").expect("loaded module");
    assert!(!loaded.is_mim && loaded.contributed);
    assert_eq!(loaded.content, fom_file("RestaurantFOMmodule-2025.xml"));
    assert_eq!(fdd.contributing_module_designators(), ["RestaurantFOMmodule-2025.xml"]);
    assert_eq!(fdd.mim_designator(), "HLAstandardMIM");

    // Class tree and inherited attributes.
    let employee = fdd.object_class_by_name("Employee").unwrap();
    let server = fdd.object_class_by_name("HLAobjectRoot.Employee.Server").unwrap();
    let drink = fdd.object_class_by_name("Food.Drink").unwrap();
    let soda = fdd.object_class_by_name("Food.Drink.Soda").unwrap();
    let light = fdd.object_class_by_name("Food.Drink.Soda.Light").unwrap();
    assert!(fdd.is_object_subclass_of(server, employee));
    assert!(fdd.is_object_subclass_of(light, drink));
    assert!(!fdd.is_object_subclass_of(light, employee));
    assert_eq!(fdd.object_class(employee).unwrap().sharing, Sharing::Neither);
    assert_eq!(fdd.object_class(drink).unwrap().sharing, Sharing::Subscribe);
    assert_eq!(fdd.object_class(drink).unwrap().semantics.as_deref(), Some("Liquid accompaniment to meal"));
    let pay_rate = fdd.attribute_by_name(employee, "PayRate").unwrap();
    assert_eq!(fdd.attribute_by_name(server, "PayRate"), Some(pay_rate));
    assert_eq!(fdd.attribute(pay_rate).unwrap().value_required, Some(true));
    assert_eq!(fdd.attribute(pay_rate).unwrap().update_type, Some(UpdateType::Conditional));
    assert_eq!(fdd.attribute(pay_rate).unwrap().update_condition.as_deref(), Some("Merit increase"));
    let cups = fdd.attribute_by_name(drink, "NumberCups").unwrap();
    let flavor = fdd.attribute_by_name(soda, "Flavor").unwrap();
    assert_eq!(fdd.attribute_by_name(light, "NumberCups"), Some(cups));
    assert_eq!(fdd.attribute_by_name(light, "Flavor"), Some(flavor));
    assert_eq!(fdd.attribute_by_name(drink, "Flavor"), None);
    assert!(fdd.attribute_by_name(light, "HLAprivilegeToDeleteObject").is_some());

    // Available dimensions are inherited (clause 3, 9.1.2).
    let bar_quantity = fdd.dimension_by_name("BarQuantity").unwrap();
    let soda_flavor = fdd.dimension_by_name("SodaFlavor").unwrap();
    let sweetener = fdd.dimension_by_name("Sweetener").unwrap();
    let as_vec = |class| fdd.object_class_dimensions(class).unwrap().iter().copied().collect::<Vec<_>>();
    assert_eq!(as_vec(drink), [bar_quantity]);
    assert_eq!(fdd.object_class(soda).unwrap().declared_dimensions, [soda_flavor]);
    let mut expected = vec![bar_quantity, soda_flavor];
    expected.sort();
    assert_eq!(as_vec(soda), expected);
    assert!(fdd.object_class_dimensions(light).unwrap().contains(&sweetener));
    assert_eq!(fdd.object_class_dimensions(light).unwrap().len(), 3);
    assert!(fdd.object_class_dimensions(employee).unwrap().is_empty());
    assert_eq!(fdd.dimension_upper_bound(soda_flavor), Some(4));
    assert_eq!(
        fdd.dimension(soda_flavor).unwrap().value,
        Some(DimensionDefault::Range { lower: 0, upper: 4 })
    );
    assert_eq!(fdd.dimension(soda_flavor).unwrap().value.unwrap().range(), Some((0, 4)));
    assert_eq!(fdd.dimension(soda_flavor).unwrap().input_data_types, ["FlavorType"]);

    // Interaction classes, parameters, interaction class dimensions.
    let served = fdd.interaction_class_by_name("CustomerTransactions.FoodServed.MainCourseServed").unwrap();
    let transactions = fdd.interaction_class_by_name("CustomerTransactions").unwrap();
    assert!(fdd.is_interaction_subclass_of(served, transactions));
    assert!(fdd.parameter_by_name(served, "TemperatureOk").is_some());
    assert!(fdd.parameter_by_name(served, "AccuracyOk").is_some());
    let server_id = fdd.dimension_by_name("ServerId").unwrap();
    assert!(fdd.interaction_class_dimensions(served).unwrap().contains(&server_id));
    assert!(fdd.interaction_class_dimensions(transactions).unwrap().is_empty());
    let class = fdd.interaction_class(served).unwrap();
    assert_eq!(class.order, OrderType::TimeStamp);
    assert_eq!(class.sharing, Sharing::Publish);
    assert_eq!(fdd.transportation_name(class.transportation), Some("HLAreliable"));

    // Directed interactions (5.1): declared on Server.
    let take_order = fdd.interaction_class_by_name("ServerAction.TakeOrder").unwrap();
    let directed = fdd.directed_interaction(server, take_order).expect("declared directed interaction");
    assert_eq!(directed.sharing, Sharing::PublishSubscribe);
    assert_eq!(directed.declared_in, server);
    assert!(fdd.directed_interaction(employee, take_order).is_none());
    assert!(fdd.directed_interactions_of(employee).is_empty());

    // Transportation types, update rates, switches, time.
    let priority = fdd.transportation_by_name("PriorityBestEffort").unwrap();
    assert_eq!(priority, TransportationId(2));
    assert!(!fdd.transportation(priority).unwrap().reliable);
    assert_eq!(fdd.update_rate_value("High"), Some(30.0));
    assert_eq!(fdd.update_rate_value("Medium"), Some(5.0));
    assert_eq!(fdd.update_rate_value("Low"), Some(0.2));
    assert_eq!(fdd.update_rate_value("Slow"), None);
    let high = fdd.update_rate_by_name("High").unwrap();
    assert_eq!(fdd.update_rate(high).unwrap().name, "High");
    let switches = fdd.switches();
    assert!(switches.auto_provide);
    assert!(switches.attribute_relevance_advisory);
    assert!(switches.object_class_relevance_advisory);
    assert!(switches.interaction_relevance_advisory);
    assert!(!switches.attribute_scope_advisory);
    assert!(!switches.convey_region_designator_sets);
    // Not specified by the Restaurant FOM: the default of 4.13.3.
    assert_eq!(switches.automatic_resign_action, ResignAction::CancelThenDeleteThenDivest);
    assert!(fdd.is_switch_specified(Switch::AutoProvide));
    assert!(!fdd.is_switch_specified(Switch::ServiceReporting));
    assert!(fdd.switches_final());
    assert_eq!(fdd.time().logical_time.as_deref(), Some("HLAinteger64Time"));
    assert_eq!(fdd.time().logical_time_interval.as_deref(), Some("HLAinteger64Time"));

    // Data types.
    match fdd.data_type("DrinkGarnish") {
        Some(DataType::VariantRecord(variant)) => {
            assert!(variant.is_extendable());
            assert_eq!(variant.alternatives.len(), 2);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(fdd.data_type("EmployeeReference"), Some(DataType::Reference(_))));
}

#[test]
fn extension_module_extends_existing_classes_and_types() {
    let mut fdd = restaurant_fdd();
    let before = id_snapshot(&fdd);
    let soda = fdd.object_class_by_name("Food.Drink.Soda").unwrap();
    let light = fdd.object_class_by_name("Food.Drink.Soda.Light").unwrap();
    let server = fdd.object_class_by_name("Employee.Server").unwrap();
    let pays = fdd.interaction_class_by_name("CustomerTransactions.CustomerPays").unwrap();
    let attributes_of_light = fdd.attributes_of(light).len();
    let parameters_of_pays = fdd.parameters_of(pays).len();
    let drink_types = match fdd.data_type("DrinkType") {
        Some(DataType::Enumerated(e)) => e.enumerators.len(),
        other => panic!("unexpected {other:?}"),
    };

    let report = fdd.merge(&[restaurant_extension()]).expect("the extension merges");
    assert!(report.modules[0].contributed);
    assert_ids_kept(&before, &fdd);
    assert_eq!(
        fdd.contributing_module_designators(),
        ["RestaurantFOMmodule-2025.xml", "RestaurantExtensionFOMmodule-2025.xml"]
    );
    let has = |category: ChangeCategory, item: &str| {
        report.modules[0].changes.iter().any(|c| c.category == category && c.item == item)
    };
    assert!(has(ChangeCategory::Attribute, "HLAobjectRoot.Food.Drink.Soda.Organic"));
    assert!(has(ChangeCategory::ObjectClass, "HLAobjectRoot.Food.Drink.Wine"));
    assert!(has(ChangeCategory::Dimension, "WineCountry"));
    assert!(has(ChangeCategory::Parameter, "HLAinteractionRoot.CustomerTransactions.CustomerPays.Amount"));
    assert!(has(ChangeCategory::DataType, "DrinkType (extended)"));
    assert!(has(ChangeCategory::DataType, "FoodWeight"));
    assert!(!has(ChangeCategory::ObjectClass, "HLAobjectRoot.Food.Drink.Soda"), "Soda was only extended");
    assert!(!has(ChangeCategory::Switch, "objectClassRelevanceAdvisory"), "the switch repeats the value");

    // Attribute added to an existing class, inherited by its existing subclass, with a new id.
    let organic = fdd.attribute_by_name(soda, "Organic").expect("added attribute");
    assert!(!before.iter().any(|entry| entry.starts_with(&format!("A{organic} "))));
    assert_eq!(fdd.attribute(organic).unwrap().declaring_class, soda);
    assert_eq!(fdd.attribute_by_name(light, "Organic"), Some(organic));
    assert_eq!(fdd.attributes_of(light).len(), attributes_of_light + 1);
    assert!(fdd.class_has_attribute(light, organic));
    assert!(!fdd.class_has_attribute(server, organic));
    assert_eq!(fdd.object_class(soda).unwrap().sharing, Sharing::PublishSubscribe);

    // New class with a class dimension; it also inherits the dimension of Drink.
    let wine = fdd.object_class_by_name("Food.Drink.Wine").expect("new class");
    let wine_country = fdd.dimension_by_name("WineCountry").unwrap();
    let bar_quantity = fdd.dimension_by_name("BarQuantity").unwrap();
    assert_eq!(fdd.dimension_upper_bound(wine_country), Some(900));
    assert!(fdd.dimension(wine_country).unwrap().input_data_types.is_empty());
    let dimensions = fdd.object_class_dimensions(wine).unwrap();
    assert!(dimensions.contains(&wine_country) && dimensions.contains(&bar_quantity));
    assert!(fdd.attribute_by_name(wine, "NumberCups").is_some());

    // Directed interaction added to an existing class.
    let clean_floor =
        fdd.interaction_class_by_name("ServerAction.CleanFloor").expect("new interaction class");
    let take_order = fdd.interaction_class_by_name("ServerAction.TakeOrder").unwrap();
    assert!(fdd.directed_interaction(server, clean_floor).is_some());
    assert!(fdd.directed_interaction(server, take_order).is_some());
    assert_eq!(fdd.directed_interactions_of(server).len(), 2);
    assert_eq!(fdd.object_class(server).unwrap().declared_directed_interactions.len(), 2);

    // Parameter added to an existing interaction class; new subclass with a parameter.
    let amount = fdd.parameter_by_name(pays, "Amount").expect("added parameter");
    assert_eq!(fdd.parameter(amount).unwrap().data_type.as_deref(), Some("DollarAmount"));
    assert_eq!(fdd.parameters_of(pays).len(), parameters_of_pays + 1);
    let catch = fdd.interaction_class_by_name("CustomerTransactions.OrderTaken.FromCatchOfTheDay").unwrap();
    assert!(fdd.parameter_by_name(catch, "Weight").is_some());

    // Enumerator and variant alternative added to existing data types.
    match fdd.data_type("DrinkType") {
        Some(DataType::Enumerated(enumerated)) => {
            assert_eq!(enumerated.enumerators.len(), drink_types + 1);
            assert_eq!(enumerated.representation.as_deref(), Some("HLAinteger32BE"));
            let irish = enumerated.enumerators.iter().find(|e| e.name == "IrishCoffee").unwrap();
            assert_eq!(irish.values, ["3"]);
        }
        other => panic!("unexpected {other:?}"),
    }
    match fdd.data_type("DrinkGarnish") {
        Some(DataType::VariantRecord(variant)) => {
            assert_eq!(variant.alternatives.len(), 3);
            let added =
                variant.alternatives.iter().find(|a| a.enumerator.as_deref() == Some("IrishCoffee")).unwrap();
            assert_eq!(added.name.as_deref(), Some("ExtraWhippedCream"));
            assert_eq!(variant.encoding.as_deref(), Some("HLAextendableVariantRecord"));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(fdd.data_type("FoodWeight"), Some(DataType::Simple(_))));
}

#[test]
fn extension_alone_is_rejected_and_leaves_the_fdd_unchanged() {
    let mut fdd = Fdd::with_standard_mim();
    let before = fdd.clone();
    let error = fdd.merge(&[restaurant_extension()]).expect_err("the extension needs the Restaurant FOM");
    assert_eq!(error.kind(), microrti_core::ExceptionKind::InconsistentFOM);
    assert_eq!(error.designator(), "RestaurantExtensionFOMmodule-2025.xml");
    let message = error.to_string();
    assert!(message.contains("RestaurantExtensionFOMmodule-2025.xml"), "{message}");
    assert_eq!(fdd, before);
    assert!(!fdd.switches_final(), "a failed Create leaves the switches open");
}

#[test]
fn modules_of_one_call_may_come_in_any_order() {
    let mut forward = Fdd::with_standard_mim();
    forward.merge(&[restaurant(), restaurant_extension()]).expect("base then extension");
    let mut backward = Fdd::with_standard_mim();
    let report = backward.merge(&[restaurant_extension(), restaurant()]).expect("extension then base");
    assert!(report.modules.iter().all(|module| module.contributed));
    assert_same_tables(&forward, &backward);

    // One call or two calls give the same FDD, ids included.
    let mut stepwise = restaurant_fdd();
    stepwise.merge(&[restaurant_extension()]).unwrap();
    assert_eq!(stepwise, forward);

    // The ids follow the order of the modules: the extension names Employee first when it comes first.
    let first_new = ObjectClassId(4);
    assert_eq!(forward.object_class_name(first_new), Some("HLAobjectRoot.Customer"));
    assert_eq!(backward.object_class_name(first_new), Some("HLAobjectRoot.Employee"));
}

#[test]
fn ids_are_deterministic() {
    let build = || {
        let mut fdd = Fdd::with_standard_mim();
        fdd.merge(&[restaurant()]).unwrap();
        fdd.merge(&[restaurant_extension()]).unwrap();
        fdd
    };
    let (a, b) = (build(), build());
    assert_eq!(a, b);
    assert_eq!(id_snapshot(&a), id_snapshot(&b));
    // New ids continue after the MIM ids, in document order.
    assert_eq!(a.object_class_name(ObjectClassId(4)), Some("HLAobjectRoot.Customer"));
    assert_eq!(a.object_class_name(ObjectClassId(5)), Some("HLAobjectRoot.Bill"));
    assert_eq!(
        a.interaction_class_name(InteractionClassId(93)),
        Some("HLAinteractionRoot.CustomerTransactions")
    );
    assert_eq!(a.dimension_name(DimensionId(5)), Some("SodaFlavor"));
    assert_eq!(a.attribute_name(AttributeId(59)), Some("Name"));
}

#[test]
fn identical_module_twice_contributes_once() {
    let mut fdd = restaurant_fdd();
    let before = fdd.clone();

    // Same designator, same content: nothing changes, nothing is stored again.
    let report = fdd.merge(&[restaurant()]).expect("a repeated module is accepted");
    assert!(!report.modules[0].contributed);
    assert!(report.modules[0].already_loaded);
    assert!(report.modules[0].changes.is_empty());
    assert!(report.contributing_designators().is_empty());
    assert_eq!(fdd, before);

    // Same content under another designator: accepted, kept, but not listed as contributing (4.1.4.2).
    let copy = parse_module("copy-of-restaurant.xml", &fom_file("RestaurantFOMmodule-2025.xml")).unwrap();
    let report = fdd.merge(&[copy]).unwrap();
    assert!(!report.modules[0].contributed);
    assert!(!report.modules[0].already_loaded);
    assert_eq!(fdd.modules().len(), 3);
    assert!(!fdd.module("copy-of-restaurant.xml").unwrap().contributed);
    assert_eq!(fdd.contributing_module_designators(), ["RestaurantFOMmodule-2025.xml"]);
    assert_eq!(fdd.object_classes(), before.object_classes());
    assert_eq!(fdd.attributes(), before.attributes());
    assert_eq!(fdd.interaction_classes(), before.interaction_classes());

    // Twice in one call: only the first contributes.
    let mut fresh = Fdd::with_standard_mim();
    let report = fresh.merge(&[restaurant(), restaurant()]).unwrap();
    assert!(report.modules[0].contributed);
    assert!(!report.modules[1].contributed);
    assert!(report.modules[1].already_loaded);
    assert_eq!(fresh.modules().len(), 2);
    assert_eq!(fresh, before);
}

#[test]
fn create_builds_mim_and_modules_in_one_step() {
    let (fdd, report) = Fdd::create(None, &[restaurant(), restaurant_extension()]).expect("create");
    assert_eq!(report.modules.len(), 2);
    assert!(fdd.switches_final());
    assert_eq!(fdd.modules().len(), 3);
    assert!(fdd.object_class_by_name("Food.Drink.Wine").is_some());

    let error = Fdd::create(None, &[restaurant_extension()]).expect_err("incomplete");
    assert_eq!(error.kind(), microrti_core::ExceptionKind::InconsistentFOM);
}
