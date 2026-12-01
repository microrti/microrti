//! The Restaurant sample FOM of the standard as a running federation: a waiter that registers object
//! instances, updates them and sends interactions, and a guest that subscribes and decodes.
//!
//! The waiter encodes with the typed layer of `microrti-encoding`: the data types of the FOM are declared
//! below as Rust types ([`FlavorType`], [`ServiceStat`], [`ServerValue`]...). The guest decodes with the
//! FOM-driven codec, which knows the data types from the FOM module alone. The demo compares the two
//! sides ([`check_demo`]), so it also checks the two layers of the encoding crate against each other.
//!
//! What the roles show of HLA:
//!
//! * the waiter registers a `Soda`, a `Water` and a `Coffee` (subclasses of `Food.Drink`) and itself as
//!   an `Employee.Server`; the guest subscribes to `Food.Drink`, `Food.Drink.Soda` and `Employee.Server`
//!   and so discovers the water and the coffee as `Drink` and the soda as `Soda` (5.1.2);
//! * the waiter sends `CustomerSeated`, `MainCourseServed`, `ByCash` and `CustomerLeaves`, all subclasses
//!   of `CustomerTransactions`; the guest subscribes to `CustomerTransactions` and `MainCourseServed`
//!   and so receives the main course with its parameters and everything else as `CustomerTransactions`
//!   (5.1.3).
//!
//! The roles advance on the wall clock ([`WallClock`]). [`Pacing`] is the seam for a time-managed variant.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use microrti_client::{
    AttributeHandle, AttributeHandleSet, AttributeHandleValueMap, Bytes, FomModule, InteractionClassHandle,
    ObjectClassHandle, ObjectInstanceHandle, ParameterHandle, ParameterHandleValueMap, ResignAction,
    RtiAmbassador,
};
use microrti_encoding::fom::Value;
use microrti_encoding::{
    Encode, HLAASCIIstring, HLAboolean, HLAfloat32BE, HLAinteger32BE, HLAunicodeString,
    HLAunsignedInteger16BE, encode_to_vec, hla_enumerated, hla_fixed_record, hla_variant_record,
};

use crate::model::{Decoded, FomModel};
use crate::observer::{Event, Observer};
use crate::session::{Session, counted, print_line};

/// The Restaurant FOM module of IEEE 1516.2-2025 (`fom/RestaurantFOMmodule-2025.xml`).
pub const RESTAURANT_FOM: &[u8] = include_bytes!("../../../fom/RestaurantFOMmodule-2025.xml");

/// Designator under which the roles hand the FOM module to the RTI.
pub const RESTAURANT_FOM_NAME: &str = "RestaurantFOMmodule-2025.xml";

/// Name of the federation execution the roles use unless told otherwise.
pub const DEFAULT_FEDERATION: &str = "Restaurant";

/// Object class of every drink; declares `NumberCups`.
pub const DRINK: &str = "HLAobjectRoot.Food.Drink";
/// Object class of a soda; adds `Flavor`.
pub const SODA: &str = "HLAobjectRoot.Food.Drink.Soda";
/// Object class of a glass of water.
pub const WATER: &str = "HLAobjectRoot.Food.Drink.Water";
/// Object class of a cup of coffee.
pub const COFFEE: &str = "HLAobjectRoot.Food.Drink.Coffee";
/// Object class of the employees who serve.
pub const SERVER: &str = "HLAobjectRoot.Employee.Server";
/// Superclass of the interactions between customers and the restaurant.
pub const CUSTOMER_TRANSACTIONS: &str = "HLAinteractionRoot.CustomerTransactions";
/// Interaction class: a customer was seated.
pub const CUSTOMER_SEATED: &str = "HLAinteractionRoot.CustomerTransactions.CustomerSeated";
/// Interaction class: a main course was served; the only class of the FOM with parameters.
pub const MAIN_COURSE_SERVED: &str = "HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed";
/// Interaction class: a customer paid cash.
pub const BY_CASH: &str = "HLAinteractionRoot.CustomerTransactions.CustomerPays.ByCash";
/// Interaction class: a customer left.
pub const CUSTOMER_LEAVES: &str = "HLAinteractionRoot.CustomerTransactions.CustomerLeaves";

/// The attributes of [`SERVER`] the waiter updates.
pub const SERVER_ATTRIBUTES: [&str; 8] =
    ["Name", "PayRate", "YearsOfService", "HomeNumber", "HomeAddress", "Efficiency", "Cheerfulness", "State"];

hla_enumerated! {
    /// Enumerated data type `FlavorType` of the Restaurant FOM.
    pub enum FlavorType: HLAinteger32BE {
        /// Cola.
        Cola = 101,
        /// Orange.
        Orange = 102,
        /// Root beer.
        RootBeer = 103,
        /// Cream soda.
        Cream = 104,
    }
}

hla_enumerated! {
    /// Enumerated data type `ServerTasks` of the Restaurant FOM: what a server is doing.
    pub enum ServerTasks: HLAinteger32BE {
        /// Taking an order.
        TakingOrder = 1,
        /// Serving.
        Serving = 2,
        /// Cleaning.
        Cleaning = 3,
        /// Calculating a bill.
        CalculatingBill = 4,
        /// Anything else.
        Other = 5,
    }
}

hla_enumerated! {
    /// Enumerated data type `ExperienceLevel` of the Restaurant FOM, the discriminant of [`ServerValue`].
    pub enum ExperienceLevel: HLAinteger32BE {
        /// In training.
        Trainee = 0,
        /// Apprentice.
        Apprentice = 1,
        /// Journeyman.
        Journeyman = 2,
        /// Senior.
        Senior = 3,
        /// Temporary staff.
        Temporary = 4,
        /// Master.
        Master = 5,
    }
}

hla_fixed_record! {
    /// Fixed record data type `ServiceStat` of the Restaurant FOM: was each part of the dish right.
    pub struct ServiceStat {
        /// Field `EntreeOk`.
        pub entree_ok: HLAboolean,
        /// Field `Veggy1Ok`.
        pub veggy1_ok: HLAboolean,
        /// Field `Veggy2Ok`.
        pub veggy2_ok: HLAboolean,
    }
}

hla_fixed_record! {
    /// Fixed record data type `AddressType` of the Restaurant FOM.
    pub struct AddressType {
        /// Field `Name`.
        pub name: HLAASCIIstring,
        /// Field `Street`.
        pub street: HLAASCIIstring,
        /// Field `City`.
        pub city: HLAASCIIstring,
        /// Field `State`.
        pub state: HLAASCIIstring,
        /// Field `Zip`.
        pub zip: HLAASCIIstring,
    }
}

hla_variant_record! {
    /// Variant record data type `ServerValue` of the Restaurant FOM: what is known about a server
    /// depends on the experience level. The FOM gives every level without an alternative of its own the
    /// alternative `Rating` (`HLAother`); a Rust variant names one level each.
    pub enum ServerValue: ExperienceLevel {
        /// Alternative `CoursePassed` of a trainee.
        CoursePassed(HLAboolean) = ExperienceLevel::Trainee,
        /// Alternative `Rating` of an apprentice.
        ApprenticeRating(i32 as HLAinteger32BE) = ExperienceLevel::Apprentice,
        /// Alternative `Rating` of a journeyman.
        JourneymanRating(i32 as HLAinteger32BE) = ExperienceLevel::Journeyman,
        /// Alternative `Rating` of a senior.
        SeniorRating(i32 as HLAinteger32BE) = ExperienceLevel::Senior,
        /// Alternative `TempAgency` of temporary staff.
        TempAgency(HLAunicodeString) = ExperienceLevel::Temporary,
        /// Alternative `Rating` of a master.
        MasterRating(i32 as HLAinteger32BE) = ExperienceLevel::Master,
    }
}

/// The agency in the `Cheerfulness` attribute of the waiter (alternative `TempAgency`).
pub const AGENCY: &str = "Speedy Staff";

/// The city in the `HomeAddress` attribute of the waiter.
pub const CITY: &str = "Springfield";

/// What the waiter sends in one round. Every value is a function of the round number, so that a
/// receiver can check what it decoded.
#[derive(Clone, Debug, PartialEq)]
pub struct RoundState {
    /// `NumberCups` of the soda.
    pub soda_cups: u16,
    /// `NumberCups` of the water.
    pub water_cups: u16,
    /// `NumberCups` of the coffee.
    pub coffee_cups: u16,
    /// `Flavor` of the soda.
    pub flavor: FlavorType,
    /// `State` of the server.
    pub task: ServerTasks,
    /// `PayRate` of the server (data type `DollarRate`).
    pub pay_rate: f32,
    /// The rating in `Efficiency` of the server (alternative `Rating` of a senior).
    pub rating: i32,
    /// Parameter `TemperatureOk` of the main course.
    pub temperature: ServiceStat,
    /// Parameter `AccuracyOk` of the main course.
    pub accuracy: ServiceStat,
    /// Parameter `TimelinessOk` of the main course.
    pub timely: bool,
}

/// The values of a round, counted from 1.
pub fn round_state(round: u64) -> RoundState {
    let cups = |factor: u64| u16::try_from(round.wrapping_mul(factor) % 1000).unwrap_or(0);
    let pick = |count: usize| usize::try_from(round % count as u64).unwrap_or(0);
    let stat = |entree: bool, first: bool, second: bool| ServiceStat {
        entree_ok: HLAboolean(entree),
        veggy1_ok: HLAboolean(first),
        veggy2_ok: HLAboolean(second),
    };
    RoundState {
        soda_cups: cups(1),
        water_cups: cups(2),
        coffee_cups: cups(3),
        flavor: FlavorType::ALL[pick(FlavorType::ALL.len())],
        task: ServerTasks::ALL[pick(ServerTasks::ALL.len())],
        pay_rate: 12.5 + 0.25 * f32::from(cups(1) % 16),
        rating: i32::from(cups(1) % 10),
        temperature: stat(true, round.is_multiple_of(2), true),
        accuracy: stat(round.is_multiple_of(3), true, false),
        timely: !round.is_multiple_of(2),
    }
}

/// How a role gets from one step to the next.
///
/// Today the only implementation is the wall clock. A time-managed role implements this trait with Time
/// Advance Request and Time Advance Grant (8.8, 8.13) and sends its updates and interactions with the
/// timestamp of the step; the roles themselves stay as they are.
pub trait Pacing {
    /// Waits until the next step is due. Returns `false` when `stop` was raised: the role ends.
    fn next_step(&mut self, session: &Session, stop: &AtomicBool) -> Result<bool>;
}

/// Steps at a fixed period of wall-clock time; the first step is due at once.
#[derive(Clone, Debug)]
pub struct WallClock {
    period: Duration,
    due: Instant,
}

impl WallClock {
    /// A clock with the given period.
    pub fn new(period: Duration) -> Self {
        WallClock { period, due: Instant::now() }
    }
}

impl Pacing for WallClock {
    fn next_step(&mut self, session: &Session, stop: &AtomicBool) -> Result<bool> {
        loop {
            if stop.load(Ordering::SeqCst) {
                return Ok(false);
            }
            let left = self.due.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            // Nothing the RTI tells a sender matters to it here, but taking the callbacks keeps the queue
            // short and notices a lost connection.
            session.next_callback(left.min(Duration::from_millis(50)))?;
        }
        self.due += self.period;
        Ok(true)
    }
}

/// How the waiter runs.
#[derive(Clone, Debug)]
pub struct WaiterOptions {
    /// Name of the federation execution; created when it does not exist.
    pub federation: String,
    /// Federate name, also the `Name` attribute of the server object.
    pub name: String,
    /// Number of rounds after which the waiter leaves; `None`: until stopped.
    pub rounds: Option<u64>,
    /// Leave the federation execution in place when resigning as the last federate.
    pub keep_federation: bool,
    /// Print one line per round.
    pub verbose: bool,
}

/// What the waiter did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WaiterReport {
    /// The federate name of the waiter.
    pub name: String,
    /// Number of complete rounds.
    pub rounds: u64,
    /// The object instances registered: instance name and the class it was registered at.
    pub objects: BTreeMap<String, String>,
    /// Number of Update Attribute Values invocations.
    pub updates: u64,
    /// Number of interactions sent, by the class they were sent at.
    pub interactions: BTreeMap<String, u64>,
}

fn encoded<T: Encode>(value: &T) -> Bytes {
    Bytes::from(encode_to_vec(value))
}

fn ascii(text: &str) -> Result<HLAASCIIstring> {
    HLAASCIIstring::new(text).map_err(|error| anyhow!("`{text}` is no HLAASCIIstring: {error}"))
}

/// An object class the waiter publishes, with the handles of its attributes by name.
struct Published {
    class: ObjectClassHandle,
    attributes: BTreeMap<&'static str, AttributeHandle>,
}

impl Published {
    fn new(rti: &RtiAmbassador, class_name: &str, names: &[&'static str]) -> Result<Published> {
        let class =
            rti.get_object_class_handle(class_name).with_context(|| format!("object class {class_name}"))?;
        let mut attributes = BTreeMap::new();
        for name in names {
            let handle = rti
                .get_attribute_handle(&class, name)
                .with_context(|| format!("attribute {name} of object class {class_name}"))?;
            attributes.insert(*name, handle);
        }
        let set: AttributeHandleSet = attributes.values().cloned().collect();
        rti.publish_object_class_attributes(&class, &set).with_context(|| format!("publish {class_name}"))?;
        Ok(Published { class, attributes })
    }

    /// The handle value map of an update: attribute names with their encoded values.
    fn values(&self, values: Vec<(&str, Bytes)>) -> Result<AttributeHandleValueMap> {
        let mut map = AttributeHandleValueMap::new();
        for (name, value) in values {
            let handle =
                self.attributes.get(name).ok_or_else(|| anyhow!("attribute {name} is not published"))?;
            map.insert(handle.clone(), value);
        }
        Ok(map)
    }
}

/// An interaction class the waiter publishes, with the handles of its parameters by name.
struct Sent {
    name: &'static str,
    class: InteractionClassHandle,
    parameters: BTreeMap<&'static str, ParameterHandle>,
}

impl Sent {
    fn new(rti: &RtiAmbassador, class_name: &'static str, names: &[&'static str]) -> Result<Sent> {
        let class = rti
            .get_interaction_class_handle(class_name)
            .with_context(|| format!("interaction class {class_name}"))?;
        let mut parameters = BTreeMap::new();
        for name in names {
            let handle = rti
                .get_parameter_handle(&class, name)
                .with_context(|| format!("parameter {name} of interaction class {class_name}"))?;
            parameters.insert(*name, handle);
        }
        rti.publish_interaction_class(&class).with_context(|| format!("publish {class_name}"))?;
        Ok(Sent { name: class_name, class, parameters })
    }

    fn send(
        &self,
        rti: &RtiAmbassador,
        values: Vec<(&str, Bytes)>,
        tag: &[u8],
        report: &mut WaiterReport,
    ) -> Result<()> {
        let mut map = ParameterHandleValueMap::new();
        for (name, value) in values {
            let handle = self.parameters.get(name).ok_or_else(|| anyhow!("parameter {name} is unknown"))?;
            map.insert(handle.clone(), value);
        }
        rti.send_interaction(&self.class, &map, tag).with_context(|| format!("send {}", self.name))?;
        *report.interactions.entry(self.name.to_owned()).or_default() += 1;
        Ok(())
    }
}

/// The waiter: creates the federation execution if needed, joins, registers a soda, a water, a coffee
/// and itself, then updates all of them and sends four interactions every round until `stop` is raised
/// or the rounds of the options are done. Resigns deleting its object instances.
pub fn run_waiter(
    session: &Session,
    options: &WaiterOptions,
    pacing: &mut dyn Pacing,
    stop: &AtomicBool,
) -> Result<WaiterReport> {
    let rti = &session.rti;
    let say = |line: String| print_line(format!("[{}] {line}", options.name));
    let module = FomModule::content(RESTAURANT_FOM_NAME, RESTAURANT_FOM);
    let created = session.create_federation_if_needed(&options.federation, &module)?;
    rti.join_federation_execution_with_name(&options.name, "waiter", &options.federation).with_context(
        || format!("cannot join federation execution {} as {}", options.federation, options.name),
    )?;
    // The Restaurant FOM does not say what happens to the object instances of a federate that is lost
    // (4.1.6). Should this process die, they are to go with it.
    rti.set_automatic_resign_directive(ResignAction::CancelThenDeleteThenDivest)
        .context("Set Automatic Resign Directive")?;
    let how = if created { "created and joined" } else { "joined" };
    say(format!("{how} federation execution {}", options.federation))?;

    let soda = Published::new(rti, SODA, &["NumberCups", "Flavor"])?;
    let water = Published::new(rti, WATER, &["NumberCups"])?;
    let coffee = Published::new(rti, COFFEE, &["NumberCups"])?;
    let server = Published::new(rti, SERVER, &SERVER_ATTRIBUTES)?;
    let seated = Sent::new(rti, CUSTOMER_SEATED, &[])?;
    let served = Sent::new(rti, MAIN_COURSE_SERVED, &["TemperatureOk", "AccuracyOk", "TimelinessOk"])?;
    let paid = Sent::new(rti, BY_CASH, &[])?;
    let left = Sent::new(rti, CUSTOMER_LEAVES, &[])?;

    let mut report = WaiterReport { name: options.name.clone(), ..WaiterReport::default() };
    let mut register = |published: &Published, class_name: &str| -> Result<ObjectInstanceHandle> {
        let object = rti
            .register_object_instance(&published.class)
            .with_context(|| format!("register a {class_name}"))?;
        let name = rti.get_object_instance_name(&object).context("Get Object Instance Name")?;
        report.objects.insert(name, class_name.to_owned());
        Ok(object)
    };
    let soda_object = register(&soda, SODA)?;
    let water_object = register(&water, WATER)?;
    let coffee_object = register(&coffee, COFFEE)?;
    let server_object = register(&server, SERVER)?;
    say(format!("ready: {} object instances registered", report.objects.len()))?;

    let address = AddressType {
        name: ascii("W. Aiter")?,
        street: ascii("1 Main Street")?,
        city: ascii(CITY)?,
        state: ascii("IL")?,
        zip: ascii("62701")?,
    };
    while options.rounds.is_none_or(|limit| report.rounds < limit) && pacing.next_step(session, stop)? {
        let round = report.rounds + 1;
        let state = round_state(round);
        let tag = format!("round {round}");
        let tag = tag.as_bytes();

        let cups = |count: u16| ("NumberCups", encoded(&HLAunsignedInteger16BE(count)));
        let updates = [
            (&soda_object, soda.values(vec![cups(state.soda_cups), ("Flavor", encoded(&state.flavor))])?),
            (&water_object, water.values(vec![cups(state.water_cups)])?),
            (&coffee_object, coffee.values(vec![cups(state.coffee_cups)])?),
            (
                &server_object,
                server.values(vec![
                    ("Name", encoded(&HLAunicodeString::new(options.name.clone()))),
                    ("PayRate", encoded(&HLAfloat32BE(state.pay_rate))),
                    ("YearsOfService", encoded(&HLAinteger32BE(7))),
                    ("HomeNumber", encoded(&ascii("555-0100")?)),
                    ("HomeAddress", encoded(&address)),
                    ("Efficiency", encoded(&ServerValue::SeniorRating(state.rating))),
                    ("Cheerfulness", encoded(&ServerValue::TempAgency(HLAunicodeString::new(AGENCY)))),
                    ("State", encoded(&state.task)),
                ])?,
            ),
        ];
        for (object, values) in &updates {
            rti.update_attribute_values(object, values, tag).context("Update Attribute Values")?;
            report.updates += 1;
        }

        seated.send(rti, Vec::new(), tag, &mut report)?;
        let main_course = vec![
            ("TemperatureOk", encoded(&state.temperature)),
            ("AccuracyOk", encoded(&state.accuracy)),
            ("TimelinessOk", encoded(&HLAboolean(state.timely))),
        ];
        served.send(rti, main_course, tag, &mut report)?;
        paid.send(rti, Vec::new(), tag, &mut report)?;
        left.send(rti, Vec::new(), tag, &mut report)?;

        report.rounds = round;
        if options.verbose {
            say(format!(
                "round {round}: {} cups of {:?} soda, {:?}",
                state.soda_cups, state.flavor, state.task
            ))?;
        }
    }

    rti.resign_federation_execution(ResignAction::DeleteObjectsThenDivest)
        .context("Resign Federation Execution")?;
    let destroyed = !options.keep_federation && session.destroy_federation_if_last(&options.federation)?;
    let sent: u64 = report.interactions.values().sum();
    let end = if destroyed { "; federation execution destroyed" } else { "" };
    say(format!(
        "left after {}: {} and {} sent{end}",
        counted(report.rounds, "round", "rounds"),
        counted(report.updates, "update", "updates"),
        counted(sent, "interaction", "interactions"),
    ))?;
    Ok(report)
}

/// How the guest runs.
#[derive(Clone, Debug)]
pub struct GuestOptions {
    /// Name of the federation execution; created when it does not exist.
    pub federation: String,
    /// Federate name.
    pub name: String,
    /// Print every event.
    pub verbose: bool,
}

/// What the guest saw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuestReport {
    /// The object instances discovered: instance name and the class each was discovered as.
    pub discovered: BTreeMap<String, String>,
    /// The object instances removed.
    pub removed: BTreeSet<String>,
    /// Number of Reflect Attribute Values callbacks per object instance.
    pub reflects: BTreeMap<String, u64>,
    /// Number of interactions, by the class they were received as.
    pub interactions: BTreeMap<String, u64>,
    /// The latest value of every attribute, by instance name and attribute name.
    pub attributes: BTreeMap<(String, String), Value>,
    /// The latest value of every parameter, by interaction class and parameter name.
    pub parameters: BTreeMap<(String, String), Value>,
    /// Values that could not be decoded, with the reason.
    pub undecoded: Vec<String>,
}

impl GuestReport {
    /// One line with the counts.
    pub fn summary(&self) -> String {
        format!(
            "{} discovered, {} removed, {}, {}",
            counted(self.discovered.len() as u64, "object instance", "object instances"),
            self.removed.len(),
            counted(self.reflects.values().sum::<u64>(), "reflect", "reflects"),
            counted(self.interactions.values().sum::<u64>(), "interaction", "interactions"),
        )
    }
}

/// The guest: joined, subscribed and counting.
pub struct Guest<'a> {
    session: &'a Session,
    options: GuestOptions,
    observer: Observer,
    report: GuestReport,
}

impl<'a> Guest<'a> {
    /// Creates the federation execution if needed, joins and subscribes to [`DRINK`], [`SODA`],
    /// [`SERVER`], [`CUSTOMER_TRANSACTIONS`] and [`MAIN_COURSE_SERVED`].
    pub fn join(session: &'a Session, options: GuestOptions) -> Result<Guest<'a>> {
        let rti = &session.rti;
        let module = FomModule::content(RESTAURANT_FOM_NAME, RESTAURANT_FOM);
        session.create_federation_if_needed(&options.federation, &module)?;
        rti.join_federation_execution_with_name(&options.name, "guest", &options.federation).with_context(
            || format!("cannot join federation execution {} as {}", options.federation, options.name),
        )?;
        let mut observer = Observer::new(FomModel::from_content(RESTAURANT_FOM_NAME, RESTAURANT_FOM)?);
        for class in [CUSTOMER_TRANSACTIONS, MAIN_COURSE_SERVED] {
            observer
                .subscribe_interaction_class(rti, class)
                .with_context(|| format!("subscribe to {class}"))?;
        }
        // The subclass first: a soda that exists already is discovered by the first subscription that
        // covers it and keeps that class (6.9).
        for class in [SODA, DRINK, SERVER] {
            observer.subscribe_object_class(rti, class).with_context(|| format!("subscribe to {class}"))?;
        }
        print_line(format!(
            "[{}] joined federation execution {} and subscribed",
            options.name, options.federation
        ))?;
        Ok(Guest { session, options, observer, report: GuestReport::default() })
    }

    /// Takes the next callback, waiting for at most `wait`, and counts it. Returns whether there was one.
    pub fn poll(&mut self, wait: Duration) -> Result<bool> {
        let Some(callback) = self.session.next_callback(wait)? else { return Ok(false) };
        if let Some(event) = self.observer.explain(&self.session.rti, callback) {
            if self.options.verbose {
                print_line(format!("[{}] {event}", self.options.name))?;
            }
            self.count(event);
        }
        Ok(true)
    }

    fn count(&mut self, event: Event) {
        let report = &mut self.report;
        let mut keep = |place: &mut BTreeMap<(String, String), Value>,
                        owner: &str,
                        name: String,
                        value: Decoded| match value {
            Decoded::Value(value) => {
                place.insert((owner.to_owned(), name), value);
            }
            Decoded::Undecoded { reason, .. } => {
                report.undecoded.push(format!("{name} of {owner}: {reason}"))
            }
        };
        match event {
            Event::Discover { object, class, .. } => {
                report.discovered.insert(object, class);
            }
            Event::Reflect { object, attributes, .. } => {
                *report.reflects.entry(object.clone()).or_default() += 1;
                for (name, value) in attributes {
                    keep(&mut report.attributes, &object, name, value);
                }
            }
            Event::Interaction { class, parameters, .. } => {
                *report.interactions.entry(class.clone()).or_default() += 1;
                for (name, value) in parameters {
                    keep(&mut report.parameters, &class, name, value);
                }
            }
            Event::Remove { object, .. } => {
                report.removed.insert(object);
            }
        }
    }

    /// What the guest has seen so far.
    pub fn report(&self) -> &GuestReport {
        &self.report
    }

    /// Resigns, destroys the federation execution when the guest was the last federate, and returns
    /// what the guest saw.
    pub fn leave(self) -> Result<GuestReport> {
        self.session
            .rti
            .resign_federation_execution(ResignAction::NoAction)
            .context("Resign Federation Execution")?;
        self.session.destroy_federation_if_last(&self.options.federation)?;
        print_line(format!("[{}] left: {}", self.options.name, self.report.summary()))?;
        Ok(self.report)
    }
}

/// The class a guest discovers an instance as, given the class the waiter registered it at: the nearest
/// class the guest subscribes to.
pub fn discovered_as(registered: &str) -> &str {
    if registered == SODA || registered == SERVER { registered } else { DRINK }
}

/// The class a guest receives an interaction as, given the class the waiter sent it at.
pub fn received_as(sent: &str) -> &str {
    if sent == MAIN_COURSE_SERVED { sent } else { CUSTOMER_TRANSACTIONS }
}

/// Compares what a guest saw with what the waiter did, assuming the guest was subscribed before the
/// waiter registered anything and saw the waiter resign. Returns one line per difference; none when the
/// guest saw everything, exactly once, with the values of the last round.
pub fn check_demo(waiter: &WaiterReport, guest: &GuestReport) -> Vec<String> {
    let mut problems = Vec::new();
    let state = round_state(waiter.rounds);
    for (object, class) in &waiter.objects {
        let expected = discovered_as(class);
        match guest.discovered.get(object) {
            Some(found) if found == expected => {}
            Some(found) => {
                problems.push(format!("{object} ({class}) was discovered as {found}, not as {expected}"))
            }
            None => problems.push(format!("{object} ({class}) was not discovered")),
        }
        let reflects = guest.reflects.get(object).copied().unwrap_or(0);
        if reflects != waiter.rounds {
            let (reflects, updates) =
                (counted(reflects, "reflect", "reflects"), counted(waiter.rounds, "update", "updates"));
            problems.push(format!("{object} ({class}): {reflects} for {updates}"));
        }
        if !guest.removed.contains(object) {
            problems.push(format!("{object} ({class}) was not removed when the waiter resigned"));
        }
        if waiter.rounds == 0 {
            continue;
        }
        let attribute = |name: &str| guest.attributes.get(&(object.clone(), name.to_owned()));
        let integer = |name: &str| attribute(name).and_then(Value::as_integer);
        let enumerator = |name: &str| {
            attribute(name).and_then(Value::as_enumerator).and_then(|enumerator| enumerator.name.clone())
        };
        let mut expect = |what: &str, got: String, want: String| {
            if got != want {
                problems.push(format!("{what} of {object} ({class}) is {got}, the waiter sent {want}"));
            }
        };
        let cups = |count: u16| format!("{:?}", Some(i128::from(count)));
        match class.as_str() {
            SODA => {
                expect("NumberCups", format!("{:?}", integer("NumberCups")), cups(state.soda_cups));
                expect(
                    "Flavor",
                    format!("{:?}", enumerator("Flavor")),
                    format!("{:?}", Some(format!("{:?}", state.flavor))),
                );
            }
            WATER => expect("NumberCups", format!("{:?}", integer("NumberCups")), cups(state.water_cups)),
            COFFEE => expect("NumberCups", format!("{:?}", integer("NumberCups")), cups(state.coffee_cups)),
            _ => {
                let name = attribute("Name").and_then(Value::as_str).map(str::to_owned);
                expect("Name", format!("{name:?}"), format!("{:?}", Some(waiter.name.clone())));
                let pay = attribute("PayRate").and_then(Value::as_f64);
                expect("PayRate", format!("{pay:?}"), format!("{:?}", Some(f64::from(state.pay_rate))));
                expect(
                    "State",
                    format!("{:?}", enumerator("State")),
                    format!("{:?}", Some(format!("{:?}", state.task))),
                );
                let city = attribute("HomeAddress")
                    .and_then(|address| address.field("City"))
                    .and_then(Value::as_str);
                expect("HomeAddress.City", format!("{city:?}"), format!("{:?}", Some(CITY)));
                let variant = |name: &str| {
                    let variant = attribute(name).and_then(Value::as_variant)?;
                    Some((variant.discriminant.name.clone()?, variant.value.clone()?))
                };
                let rating = Some(("Senior".to_owned(), Value::integer(state.rating)));
                expect("Efficiency", format!("{:?}", variant("Efficiency")), format!("{rating:?}"));
                let agency = Some(("Temporary".to_owned(), Value::string(AGENCY)));
                expect("Cheerfulness", format!("{:?}", variant("Cheerfulness")), format!("{agency:?}"));
            }
        }
    }
    if guest.discovered.len() != waiter.objects.len() {
        let (found, registered) = (guest.discovered.len(), waiter.objects.len());
        problems.push(format!("{found} object instances were discovered, {registered} were registered"));
    }

    let mut expected: BTreeMap<String, u64> = BTreeMap::new();
    for (class, count) in &waiter.interactions {
        *expected.entry(received_as(class).to_owned()).or_default() += count;
    }
    if guest.interactions != expected {
        problems.push(format!("interactions received {:?}, expected {expected:?}", guest.interactions));
    }
    if waiter.rounds > 0 {
        let parameter = |name: &str| guest.parameters.get(&(MAIN_COURSE_SERVED.to_owned(), name.to_owned()));
        let stat = |sent: &ServiceStat| {
            Value::record([
                ("EntreeOk", Value::Bool(sent.entree_ok.0)),
                ("Veggy1Ok", Value::Bool(sent.veggy1_ok.0)),
                ("Veggy2Ok", Value::Bool(sent.veggy2_ok.0)),
            ])
        };
        let sent = [
            ("TemperatureOk", stat(&state.temperature)),
            ("AccuracyOk", stat(&state.accuracy)),
            ("TimelinessOk", Value::Bool(state.timely)),
        ];
        for (name, want) in sent {
            if parameter(name) != Some(&want) {
                let got = parameter(name).map(ToString::to_string);
                problems.push(format!("{name} of the last main course is {got:?}, the waiter sent {want}"));
            }
        }
    }
    problems.extend(guest.undecoded.iter().map(|problem| format!("not decoded: {problem}")));
    problems
}

#[cfg(test)]
mod tests {
    use microrti_encoding::fom::FomCodec;

    use super::*;

    /// The typed declarations above against the FOM itself: what the typed layer encodes, the
    /// FOM-driven codec decodes to the same content.
    #[test]
    fn the_rust_types_match_the_data_types_of_the_fom() {
        let model = FomModel::from_content(RESTAURANT_FOM_NAME, RESTAURANT_FOM).unwrap();
        let codec: &FomCodec = model.codec();
        for flavor in FlavorType::ALL {
            let decoded = codec.decode("FlavorType", &encode_to_vec(flavor)).unwrap();
            assert_eq!(decoded.as_enumerator().unwrap().name, Some(format!("{flavor:?}")));
        }
        for task in ServerTasks::ALL {
            let decoded = codec.decode("ServerTasks", &encode_to_vec(task)).unwrap();
            assert_eq!(decoded.as_enumerator().unwrap().name, Some(format!("{task:?}")));
        }
        assert_eq!(
            codec.decode("DrinkCount", &encode_to_vec(&HLAunsignedInteger16BE(65535))).unwrap(),
            Value::integer(65535)
        );
        assert_eq!(
            codec.decode("DollarRate", &encode_to_vec(&HLAfloat32BE(12.75))).unwrap(),
            Value::Float(12.75)
        );

        let state = round_state(4);
        let stat = codec.decode("ServiceStat", &encode_to_vec(&state.temperature)).unwrap();
        assert_eq!(stat.to_string(), "{EntreeOk: true, Veggy1Ok: true, Veggy2Ok: true}");

        let address = AddressType {
            name: ascii("A").unwrap(),
            street: ascii("B").unwrap(),
            city: ascii(CITY).unwrap(),
            state: ascii("D").unwrap(),
            zip: ascii("E").unwrap(),
        };
        let decoded = codec.decode("AddressType", &encode_to_vec(&address)).unwrap();
        assert_eq!(decoded.field("City").and_then(Value::as_str), Some(CITY));
        assert_eq!(decoded.fields().unwrap().len(), 5);

        let cases = [
            (ServerValue::CoursePassed(HLAboolean(true)), "Trainee", "CoursePassed", Value::Bool(true)),
            (ServerValue::ApprenticeRating(3), "Apprentice", "Rating", Value::integer(3)),
            (ServerValue::JourneymanRating(-4), "Journeyman", "Rating", Value::integer(-4)),
            (ServerValue::SeniorRating(9), "Senior", "Rating", Value::integer(9)),
            (
                ServerValue::TempAgency(HLAunicodeString::new(AGENCY)),
                "Temporary",
                "TempAgency",
                Value::string(AGENCY),
            ),
            (ServerValue::MasterRating(10), "Master", "Rating", Value::integer(10)),
        ];
        for (value, level, alternative, content) in cases {
            let decoded = codec.decode("ServerValue", &encode_to_vec(&value)).unwrap();
            let variant = decoded.as_variant().unwrap();
            assert_eq!(variant.discriminant.name.as_deref(), Some(level), "{value:?}");
            assert_eq!(variant.alternative.as_deref(), Some(alternative), "{value:?}");
            assert_eq!(variant.value, Some(content), "{value:?}");
        }
    }

    #[test]
    fn the_values_of_a_round_follow_from_its_number() {
        let first = round_state(1);
        assert_eq!((first.soda_cups, first.water_cups, first.coffee_cups), (1, 2, 3));
        assert_eq!((first.flavor, first.task), (FlavorType::Orange, ServerTasks::Serving));
        assert!(first.timely && !first.temperature.veggy1_ok.0);
        assert_eq!(round_state(1), round_state(1));
        assert_ne!(round_state(1), round_state(2));
        // Far into a long run the values stay inside their data types.
        let late = round_state(u64::MAX);
        assert!(late.soda_cups < 1000 && late.rating < 10 && late.pay_rate < 20.0);
    }

    fn sample() -> (WaiterReport, GuestReport) {
        let waiter = WaiterReport {
            name: "Waiter".into(),
            rounds: 0,
            objects: BTreeMap::from([
                ("soda".to_owned(), SODA.to_owned()),
                ("water".to_owned(), WATER.to_owned()),
            ]),
            updates: 0,
            interactions: BTreeMap::new(),
        };
        let guest = GuestReport {
            discovered: BTreeMap::from([
                ("soda".to_owned(), SODA.to_owned()),
                ("water".to_owned(), DRINK.to_owned()),
            ]),
            removed: BTreeSet::from(["soda".to_owned(), "water".to_owned()]),
            ..GuestReport::default()
        };
        (waiter, guest)
    }

    #[test]
    fn the_check_accepts_a_guest_that_saw_everything() {
        let (waiter, guest) = sample();
        assert_eq!(check_demo(&waiter, &guest), Vec::<String>::new());
    }

    #[test]
    fn the_check_names_every_difference() {
        let (mut waiter, mut guest) = sample();
        guest.discovered.insert("water".to_owned(), WATER.to_owned());
        guest.removed.remove("soda");
        waiter.rounds = 2;
        waiter.interactions.insert(BY_CASH.to_owned(), 2);
        guest.reflects.insert("soda".to_owned(), 2);
        guest.attributes.insert(("soda".to_owned(), "NumberCups".to_owned()), Value::integer(1));
        guest.undecoded.push("Flavor of soda: too short".to_owned());
        let problems = check_demo(&waiter, &guest).join("\n");
        for expected in [
            "water (HLAobjectRoot.Food.Drink.Water) was discovered as HLAobjectRoot.Food.Drink.Water, not as \
             HLAobjectRoot.Food.Drink",
            "soda (HLAobjectRoot.Food.Drink.Soda) was not removed",
            "water (HLAobjectRoot.Food.Drink.Water): 0 reflects for 2 updates",
            "NumberCups of soda (HLAobjectRoot.Food.Drink.Soda) is Some(1), the waiter sent Some(2)",
            "Flavor of soda (HLAobjectRoot.Food.Drink.Soda) is None",
            "interactions received {}, expected {\"HLAinteractionRoot.CustomerTransactions\": 2}",
            "TimelinessOk of the last main course is None",
            "not decoded: Flavor of soda: too short",
        ] {
            assert!(problems.contains(expected), "`{expected}` is missing in:\n{problems}");
        }
    }
}
