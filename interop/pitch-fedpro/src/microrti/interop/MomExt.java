package microrti.interop;

import hla.rti1516_2025.AttributeHandle;
import hla.rti1516_2025.AttributeHandleSet;
import hla.rti1516_2025.InteractionClassHandle;
import hla.rti1516_2025.ObjectClassHandle;
import hla.rti1516_2025.ObjectInstanceHandle;
import hla.rti1516_2025.ParameterHandle;
import hla.rti1516_2025.ParameterHandleValueMap;
import hla.rti1516_2025.ResignAction;
import hla.rti1516_2025.TimeQueryReturn;
import hla.rti1516_2025.encoding.DataElement;
import hla.rti1516_2025.encoding.DataElementFactory;
import hla.rti1516_2025.encoding.HLAattributeHandle;
import hla.rti1516_2025.encoding.HLAboolean;
import hla.rti1516_2025.encoding.HLAfederateHandle;
import hla.rti1516_2025.encoding.HLAfixedRecord;
import hla.rti1516_2025.encoding.HLAinteger16BE;
import hla.rti1516_2025.encoding.HLAinteger32BE;
import hla.rti1516_2025.encoding.HLAinteractionClassHandle;
import hla.rti1516_2025.encoding.HLAlogicalTime;
import hla.rti1516_2025.encoding.HLAlogicalTimeInterval;
import hla.rti1516_2025.encoding.HLAobjectClassHandle;
import hla.rti1516_2025.encoding.HLAobjectInstanceHandle;
import hla.rti1516_2025.encoding.HLAopaqueData;
import hla.rti1516_2025.encoding.HLAtransportationTypeHandle;
import hla.rti1516_2025.encoding.HLAunicodeString;
import hla.rti1516_2025.encoding.HLAvariableArray;
import hla.rti1516_2025.exceptions.InteractionClassNotPublished;
import hla.rti1516_2025.exceptions.NameNotFound;
import hla.rti1516_2025.exceptions.RTIexception;
import hla.rti1516_2025.time.HLAfloat64Time;
import hla.rti1516_2025.time.HLAinteger64Time;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.concurrent.TimeoutException;
import java.util.function.Predicate;

/**
 * More of the management object model (clause 11): the HLAfederation object, every attribute of the
 * HLAfederate object of the subject, requests with their reports, HLAadjust, HLAservice, the MOM
 * exception report, exception reports and service reports.
 *
 * <p>The observer sends the MOM interactions and receives the reports; the subject is the federate the
 * requests are about (the same federate in single mode, the other one in pair mode). Every value is
 * decoded with the encoders of the client library, and a value that the decoder does not consume to its
 * last byte fails the step.
 */
final class MomExt extends Group {
   private static final String OBJECTS = "HLAobjectRoot.HLAmanager.";
   private static final String INTERACTIONS = "HLAinteractionRoot.HLAmanager.";
   private static final String REQUEST = "HLAfederate.HLArequest.";
   private static final String REPORT = "HLAfederate.HLAreport.";
   private static final String SERVICE = "HLAfederate.HLAservice.";
   private static final String ADJUST = "HLAfederate.HLAadjust.";
   static final String LABEL = "InteropMomPoint";
   static final String CLASS_PUBLISHED_BY_MOM = "HLAinteractionRoot.CustomerTransactions.CustomerSeated";
   static final String CLASS_SUBSCRIBED_BY_MOM = "HLAinteractionRoot.CustomerTransactions.CustomerLeaves";

   private static final String[] FEDERATION_ATTRIBUTES = {"HLAfederationName", "HLAfederatesInFederation",
      "HLARTIversion", "HLAMIMdesignator", "HLAFOMmoduleDesignatorList", "HLAcurrentFDD", "HLAtimeImplementationName",
      "HLAlastSaveName", "HLAlastSaveTime", "HLAnextSaveName", "HLAnextSaveTime", "HLAautoProvide",
      "HLAadvisoriesUseKnownClass", "HLAdelaySubscriptionEvaluation", "HLAnonRegulatedGrant", "HLAallowRelaxedDDM"};
   private static final String[] FEDERATE_ATTRIBUTES = {"HLAfederateHandle", "HLAfederateName", "HLAfederateType",
      "HLAfederateHost", "HLARTIversion", "HLAFOMmoduleDesignatorList", "HLAtimeConstrained", "HLAtimeRegulating",
      "HLAasynchronousDelivery", "HLAfederateState", "HLAtimeManagerState", "HLAlogicalTime", "HLAlookahead",
      "HLAGALT", "HLALITS", "HLAROlength", "HLATSOlength", "HLAreflectionsReceived", "HLAupdatesSent",
      "HLAinteractionsReceived", "HLAinteractionsSent", "HLAdirectedInteractionsReceived",
      "HLAdirectedInteractionsSent", "HLAobjectInstancesThatCanBeDeleted", "HLAobjectInstancesUpdated",
      "HLAobjectInstancesReflected", "HLAobjectInstancesDeleted", "HLAobjectInstancesRemoved",
      "HLAobjectInstancesRegistered", "HLAobjectInstancesDiscovered", "HLAtimeGrantedTime", "HLAtimeAdvancingTime",
      "HLAobjectClassRelevanceAdvisory", "HLAattributeRelevanceAdvisory", "HLAattributeScopeAdvisory",
      "HLAinteractionRelevanceAdvisory", "HLAconveyRegionDesignatorSets", "HLAautomaticResignAction",
      "HLAserviceReporting", "HLAexceptionReporting", "HLAsendServiceReportsToFile", "HLAreportServiceFile"};
   /** The attributes of HLAfederate whose update type is Periodic (Table 8). */
   private static final List<String> PERIODIC = Arrays.asList("HLAlogicalTime", "HLAlookahead", "HLAGALT", "HLALITS",
         "HLAROlength", "HLATSOlength", "HLAreflectionsReceived", "HLAupdatesSent", "HLAinteractionsReceived",
         "HLAinteractionsSent", "HLAdirectedInteractionsReceived", "HLAdirectedInteractionsSent",
         "HLAobjectInstancesThatCanBeDeleted", "HLAobjectInstancesUpdated", "HLAobjectInstancesReflected",
         "HLAobjectInstancesDeleted", "HLAobjectInstancesRemoved", "HLAobjectInstancesRegistered",
         "HLAobjectInstancesDiscovered", "HLAtimeGrantedTime", "HLAtimeAdvancingTime");

   /** A condition on the decoded parameters of a report; a decoding failure fails the step. */
   private interface ReportTest {
      boolean test(Map<String, byte[]> parameters) throws Exception;
   }

   /** Observer. */
   private final Federate o;
   /** Subject. */
   private final Federate s2;
   private final boolean pair;
   private final Map<String, InteractionClassHandle> classes = new TreeMap<>();
   private final Set<String> published = new HashSet<>();
   private final Set<String> subscribed = new HashSet<>();
   private final Map<String, AttributeHandle> federateAttributes = new LinkedHashMap<>();
   private ObjectClassHandle federateClass;
   private ObjectInstanceHandle subjectInstance;
   private Map<String, byte[]> federation;
   /** Position in the observer's callback log at the end of {@link #run}, or -1. */
   private int afterRun = -1;
   private ObjectInstanceHandle federationInstance;
   private AttributeHandle lastSaveName;

   MomExt(Scenario scenario, Federate observer, Federate subject) {
      super(scenario, "momx");
      o = observer;
      s2 = subject;
      pair = observer != subject;
   }

   void run() {
      federationObject();
      federateObject();
      declarations();
      counts();
      instanceInformation();
      modules();
      synchronizationPoints();
      timing();
      switches();
      services();
      momExceptions();
      exceptionReports();
      serviceReports();
      steps.step(o.prefix + "momx.end", () -> {
         Scenario.needJoined(o);
         flush(o);
         afterRun = o.callbacks.size();
      });
   }

   /** After a federation save: HLAlastSaveName is updated when it changes (update type Conditional). */
   void afterSave() {
      step(o, "federation.lastSaveName", () -> {
         ObjectInstanceHandle instance = need(federationInstance, "HLAfederation object instance");
         String[] seen = {null};
         await(o, need(afterRun, "the first part of the group"), "reflectAttributeValues", e -> {
            byte[] value = same(e.args[0], instance) ? valueOf(e.args[1], lastSaveName) : null;
            try {
               seen[0] = value == null ? seen[0] : string(value);
            } catch (Exception x) {
               seen[0] = "undecodable: " + x.getMessage();
            }
            return value != null;
         });
         check(SaveRestore.LABEL.equals(seen[0]), "HLAlastSaveName is " + Fmt.quote(seen[0]) + " after the save "
               + Fmt.quote(SaveRestore.LABEL));
      });
   }

   /**
    * After the time management steps of the scenario: the time attributes of the HLAfederate objects.
    * The subject is time-regulating by now; in pair mode the observer is time-constrained and has enabled
    * asynchronous delivery.
    */
   void afterTime() {
      String[] names = {"HLAfederateHandle", "HLAtimeConstrained", "HLAtimeRegulating", "HLAasynchronousDelivery",
         "HLAtimeManagerState", "HLAlogicalTime", "HLAlookahead", "HLAGALT", "HLALITS"};
      step(o, "federate.timeRegulating-conditional", () -> {
         ObjectInstanceHandle instance = need(subjectInstance, "HLAfederate object instance of the subject");
         // Update type Conditional (Table 8): the RTI updates the attribute when the service is invoked,
         // without a request.
         AttributeHandle regulating = federateAttributes.get("HLAtimeRegulating");
         CallbackLog.Event event = await(o, need(afterRun, "the first part of the group"), "reflectAttributeValues",
               e -> same(e.args[0], instance) && valueOf(e.args[1], regulating) != null);
         check(bool(valueOf(event.args[1], regulating)), "HLAtimeRegulating was updated to false");
      });
      step(o, "federate.timeState", () -> {
         need(subjectInstance, "HLAfederate object instance of the subject");
         Map<String, AttributeHandle> attributes = new LinkedHashMap<>();
         AttributeHandleSet set = o.rti.getAttributeHandleSetFactory().create();
         for (String name : names) {
            attributes.put(name, federateAttributes.get(name));
            set.add(federateAttributes.get(name));
         }
         int before = o.callbacks.size();
         o.rti.requestAttributeValueUpdate(federateClass, set, tag("momx-time"));
         for (Federate f : pair ? new Federate[] {s2, o} : new Federate[] {s2}) {
            byte[] wanted = Fmt.handleBytes(f.handle);
            AttributeHandle handle = federateAttributes.get("HLAfederateHandle");
            CallbackLog.Event first = await(o, before, "reflectAttributeValues", e -> {
               byte[] value = valueOf(e.args[1], handle);
               return value != null && Arrays.equals(wanted, s.decodedFederate(o, value));
            });
            Map<String, byte[]> values = values(before, (ObjectInstanceHandle) first.args[0], attributes);
            boolean regulating = f == s2;
            boolean constrained = pair && f == o;
            Object now = time(values.get("HLAlogicalTime"));
            Object galt = time(values.get("HLAGALT"));
            Object lits = time(values.get("HLALITS"));
            Object lookahead = interval(values.get("HLAlookahead"));
            info(o, "federate.timeState", "federate=" + f.name + " HLAtimeRegulating="
                  + bool(values.get("HLAtimeRegulating")) + " HLAtimeConstrained="
                  + bool(values.get("HLAtimeConstrained")) + " HLAasynchronousDelivery="
                  + bool(values.get("HLAasynchronousDelivery")) + " HLAlogicalTime=" + Fmt.value(now)
                  + " HLAlookahead=" + Fmt.value(lookahead) + " HLAGALT=" + Fmt.value(galt) + " HLALITS="
                  + Fmt.value(lits));
            check(bool(values.get("HLAtimeRegulating")) == regulating, "HLAtimeRegulating of " + f.name + " is "
                  + !regulating);
            check(bool(values.get("HLAtimeConstrained")) == constrained, "HLAtimeConstrained of " + f.name + " is "
                  + !constrained);
            check(bool(values.get("HLAasynchronousDelivery")) == constrained, "HLAasynchronousDelivery of " + f.name
                  + " is " + !constrained);
            check(int32(values.get("HLAtimeManagerState")) == 0, "HLAtimeManagerState of " + f.name + " is "
                  + int32(values.get("HLAtimeManagerState")) + ", expected 0 (TimeGranted)");
            check(f.rti.queryLogicalTime().equals(now), "HLAlogicalTime of " + f.name + " is " + Fmt.value(now)
                  + ", Query Logical Time gives " + Fmt.value(f.rti.queryLogicalTime()));
            if (regulating) {
               check(f.rti.queryLookahead().equals(lookahead), "HLAlookahead of " + f.name + " is "
                     + Fmt.value(lookahead) + ", Query Lookahead gives " + Fmt.value(f.rti.queryLookahead()));
            } else {
               check(lookahead == null, "HLAlookahead of " + f.name + ", which is not time-regulating, is "
                     + Fmt.value(lookahead));
            }
            // 8.16, 8.18: an undefined GALT or LITS is an undefined value, that is an empty array (11.4.1 d).
            TimeQueryReturn queriedGalt = f.rti.queryGALT();
            check(queriedGalt.timeIsValid ? queriedGalt.time.equals(galt) : galt == null, "HLAGALT of " + f.name
                  + " is " + Fmt.value(galt) + ", Query GALT gives "
                  + (queriedGalt.timeIsValid ? Fmt.value(queriedGalt.time) : "no value"));
            TimeQueryReturn queriedLits = f.rti.queryLITS();
            check(queriedLits.timeIsValid ? queriedLits.time.equals(lits) : lits == null, "HLALITS of " + f.name
                  + " is " + Fmt.value(lits) + ", Query LITS gives "
                  + (queriedLits.timeIsValid ? Fmt.value(queriedLits.time) : "no value"));
         }
      });
   }

   // ------------------------------------------------------------------------------------------------
   // Objects
   // ------------------------------------------------------------------------------------------------

   private void federationObject() {
      Map<String, AttributeHandle> attributes = new LinkedHashMap<>();
      ObjectInstanceHandle[] instance = {null};
      int[] mark = {-1};
      step(o, "federation.discoverObjectInstance", () -> {
         ObjectClassHandle objectClass = o.rti.getObjectClassHandle(OBJECTS + "HLAfederation");
         AttributeHandleSet set = o.rti.getAttributeHandleSetFactory().create();
         for (String name : FEDERATION_ATTRIBUTES) {
            attributes.put(name, o.rti.getAttributeHandle(objectClass, name));
            set.add(attributes.get(name));
         }
         int before = o.callbacks.size();
         o.rti.subscribeObjectClassAttributes(objectClass, set);
         CallbackLog.Event event = await(o, before, "discoverObjectInstance", e -> same(e.args[1], objectClass));
         instance[0] = (ObjectInstanceHandle) event.args[0];
         federationInstance = instance[0];
         lastSaveName = attributes.get("HLAlastSaveName");
         mark[0] = before;
         info(o, "federation.discoverObjectInstance", "instance=" + Fmt.value(instance[0]) + " name="
               + Fmt.value(event.args[2]));
         // 11.2 b): one object instance for the federation execution.
         o.rti.requestAttributeValueUpdate(objectClass, set, tag("momx-federation"));
         flush(o);
         absent(o, before, "discoverObjectInstance", e -> same(e.args[1], objectClass) && !same(e.args[0],
               instance[0]), "there is one HLAfederation object instance");
      });
      step(o, "federation.reflectAttributeValues", () -> {
         federation = values(need(mark[0], "the subscription"), need(instance[0], "object instance"), attributes);
         check(options.federation.equals(string(federation.get("HLAfederationName"))), "HLAfederationName is "
               + Fmt.quote(string(federation.get("HLAfederationName"))));
         TreeSet<String> expected = new TreeSet<>();
         for (Federate f : s.federates) {
            if (f.joined) {
               expected.add(Fmt.hex(Fmt.handleBytes(f.handle)));
            }
         }
         TreeSet<String> members = federates(federation.get("HLAfederatesInFederation"));
         check(expected.equals(members), "HLAfederatesInFederation is " + members + ", expected " + expected);
         String version = string(federation.get("HLARTIversion"));
         String mim = string(federation.get("HLAMIMdesignator"));
         List<String> modules = strings(federation.get("HLAFOMmoduleDesignatorList"));
         String fdd = string(federation.get("HLAcurrentFDD"));
         info(o, "federation.reflectAttributeValues", "HLARTIversion=" + Fmt.quote(version) + " HLAMIMdesignator="
               + Fmt.quote(mim) + " HLAFOMmoduleDesignatorList=" + modules + " HLAcurrentFDD.length=" + fdd.length());
         check(!version.isEmpty(), "HLARTIversion is empty");
         check(!mim.isEmpty(), "HLAMIMdesignator is empty");
         check(modules.size() == 1, modules.size() + " FOM module designators, one module was given");
         check(fdd.contains("<objectModel") && fdd.contains("Soda") && fdd.contains("HLAmanager"),
               "HLAcurrentFDD is not the current FDD (no objectModel element, or the FOM module or the MIM is missing)");
         String time = string(federation.get("HLAtimeImplementationName"));
         check(o.rti.getTimeFactory().getName().equals(time), "HLAtimeImplementationName is " + Fmt.quote(time));
         check(string(federation.get("HLAlastSaveName")).isEmpty() || options.save, "HLAlastSaveName is "
               + Fmt.quote(string(federation.get("HLAlastSaveName"))) + " although nothing was saved");
         check(string(federation.get("HLAnextSaveName")).isEmpty(), "HLAnextSaveName is "
               + Fmt.quote(string(federation.get("HLAnextSaveName"))));
         // An undefined value of an array type is an empty array (11.4.1 d).
         opaque(federation.get("HLAlastSaveTime"));
         check(opaque(federation.get("HLAnextSaveTime")).length == 0, "HLAnextSaveTime has a value");
         checkSwitch("HLAautoProvide", federation, o.rti.getAutoProvideSwitch());
         checkSwitch("HLAadvisoriesUseKnownClass", federation, o.rti.getAdvisoriesUseKnownClassSwitch());
         checkSwitch("HLAdelaySubscriptionEvaluation", federation, o.rti.getDelaySubscriptionEvaluationSwitch());
         checkSwitch("HLAnonRegulatedGrant", federation, o.rti.getNonRegulatedGrantSwitch());
         checkSwitch("HLAallowRelaxedDDM", federation, o.rti.getAllowRelaxedDDMSwitch());
      });
   }

   private void federateObject() {
      int[] mark = {-1};
      Map<String, byte[]> values = new TreeMap<>();
      step(o, "federate.reflectAttributeValues", () -> {
         federateClass = o.rti.getObjectClassHandle(OBJECTS + "HLAfederate");
         AttributeHandleSet set = o.rti.getAttributeHandleSetFactory().create();
         for (String name : FEDERATE_ATTRIBUTES) {
            federateAttributes.put(name, o.rti.getAttributeHandle(federateClass, name));
            set.add(federateAttributes.get(name));
         }
         int before = o.callbacks.size();
         o.rti.subscribeObjectClassAttributes(federateClass, set);
         o.rti.requestAttributeValueUpdate(federateClass, set, tag("momx-federate"));
         byte[] wanted = Fmt.handleBytes(s2.handle);
         AttributeHandle handle = federateAttributes.get("HLAfederateHandle");
         CallbackLog.Event first = await(o, before, "reflectAttributeValues", e -> {
            byte[] value = valueOf(e.args[1], handle);
            return value != null && Arrays.equals(wanted, s.decodedFederate(o, value));
         });
         subjectInstance = (ObjectInstanceHandle) first.args[0];
         mark[0] = before;
         values.putAll(values(before, subjectInstance, federateAttributes));
         check(s2.name.equals(string(values.get("HLAfederateName"))), "HLAfederateName is "
               + Fmt.quote(string(values.get("HLAfederateName"))));
         check(Scenario.FEDERATE_TYPE.equals(string(values.get("HLAfederateType"))), "HLAfederateType is "
               + Fmt.quote(string(values.get("HLAfederateType"))));
         info(o, "federate.reflectAttributeValues", "instance=" + Fmt.value(subjectInstance) + " HLAfederateHost="
               + Fmt.quote(string(values.get("HLAfederateHost"))) + " HLAFOMmoduleDesignatorList="
               + strings(values.get("HLAFOMmoduleDesignatorList")) + " HLAreportServiceFile="
               + Fmt.quote(string(values.get("HLAreportServiceFile"))));
         if (federation != null) {
            check(string(federation.get("HLARTIversion")).equals(string(values.get("HLARTIversion"))),
                  "HLARTIversion of the federate differs from the one of the federation");
         }
      });
      step(o, "federate.state", () -> {
         need(mark[0], "the reflection of the HLAfederate object");
         check(!bool(values.get("HLAtimeConstrained")), "HLAtimeConstrained is true");
         check(!bool(values.get("HLAtimeRegulating")), "HLAtimeRegulating is true");
         check(!bool(values.get("HLAasynchronousDelivery")), "HLAasynchronousDelivery is true");
         check(int32(values.get("HLAfederateState")) == 1, "HLAfederateState is "
               + int32(values.get("HLAfederateState")) + ", expected 1 (ActiveFederate)");
         check(int32(values.get("HLAtimeManagerState")) == 0, "HLAtimeManagerState is "
               + int32(values.get("HLAtimeManagerState")) + ", expected 0 (TimeGranted)");
         Object now = time(values.get("HLAlogicalTime"));
         check(now != null && now.equals(s2.rti.queryLogicalTime()), "HLAlogicalTime is " + Fmt.value(now)
               + ", Query Logical Time gives " + Fmt.value(s2.rti.queryLogicalTime()));
         info(o, "federate.state", "HLAlogicalTime=" + Fmt.value(now) + " HLAlookahead="
               + Fmt.hex(opaque(values.get("HLAlookahead"))) + " HLAGALT=" + Fmt.hex(opaque(values.get("HLAGALT")))
               + " HLALITS=" + Fmt.hex(opaque(values.get("HLALITS"))) + " HLAROlength="
               + int32(values.get("HLAROlength")) + " HLATSOlength=" + int32(values.get("HLATSOlength"))
               + " HLAtimeGrantedTime=" + int32(values.get("HLAtimeGrantedTime")) + " HLAtimeAdvancingTime="
               + int32(values.get("HLAtimeAdvancingTime")));
         check(int32(values.get("HLATSOlength")) == 0, "HLATSOlength is " + int32(values.get("HLATSOlength")));
         check(int32(values.get("HLAtimeGrantedTime")) >= 0 && int32(values.get("HLAtimeAdvancingTime")) == 0,
               "the federate never advanced: HLAtimeAdvancingTime is " + int32(values.get("HLAtimeAdvancingTime")));
      });
      step(o, "federate.counters", () -> {
         need(mark[0], "the reflection of the HLAfederate object");
         StringBuilder text = new StringBuilder();
         for (String name : FEDERATE_ATTRIBUTES) {
            if (PERIODIC.indexOf(name) >= 4 && !name.startsWith("HLAtime")) {
               text.append(' ').append(name.substring(3)).append('=').append(int32(values.get(name)));
            }
         }
         info(o, "federate.counters", text.toString().trim());
         // The subject registered one object instance, updated it once and sent one interaction.
         counter(values, "HLAobjectInstancesRegistered", 1);
         counter(values, "HLAobjectInstancesThatCanBeDeleted", 1);
         counter(values, "HLAobjectInstancesUpdated", 1);
         counter(values, "HLAupdatesSent", 1);
         counter(values, "HLAobjectInstancesDeleted", 0);
         counter(values, "HLAobjectInstancesRemoved", 0);
         counter(values, "HLAdirectedInteractionsSent", 0);
         counter(values, "HLAdirectedInteractionsReceived", 0);
         if (pair) {
            // In pair mode the subject uses no MOM interaction and subscribes to nothing.
            counter(values, "HLAinteractionsSent", 1);
            counter(values, "HLAinteractionsReceived", 0);
            counter(values, "HLAreflectionsReceived", 0);
            counter(values, "HLAobjectInstancesReflected", 0);
            counter(values, "HLAobjectInstancesDiscovered", 0);
         } else {
            check(int32(values.get("HLAinteractionsSent")) >= 1, "HLAinteractionsSent is "
                  + int32(values.get("HLAinteractionsSent")));
         }
      });
      step(o, "federate.switches", () -> {
         need(mark[0], "the reflection of the HLAfederate object");
         checkSwitch("HLAobjectClassRelevanceAdvisory", values, s2.rti.getObjectClassRelevanceAdvisorySwitch());
         checkSwitch("HLAattributeRelevanceAdvisory", values, s2.rti.getAttributeRelevanceAdvisorySwitch());
         checkSwitch("HLAattributeScopeAdvisory", values, s2.rti.getAttributeScopeAdvisorySwitch());
         checkSwitch("HLAinteractionRelevanceAdvisory", values, s2.rti.getInteractionRelevanceAdvisorySwitch());
         checkSwitch("HLAconveyRegionDesignatorSets", values, s2.rti.getConveyRegionDesignatorSetsSwitch());
         checkSwitch("HLAserviceReporting", values, s2.rti.getServiceReportingSwitch());
         checkSwitch("HLAexceptionReporting", values, s2.rti.getExceptionReportingSwitch());
         checkSwitch("HLAsendServiceReportsToFile", values, s2.rti.getSendServiceReportsToFileSwitch());
         int action = int32(values.get("HLAautomaticResignAction"));
         int expected = resignAction(s2.rti.getAutomaticResignDirective());
         check(action == expected, "HLAautomaticResignAction is " + action + ", the federate's directive is "
               + s2.rti.getAutomaticResignDirective() + " (" + expected + ")");
      });
   }

   // ------------------------------------------------------------------------------------------------
   // Requests and reports
   // ------------------------------------------------------------------------------------------------

   private void declarations() {
      step(o, "reportObjectClassSubscription", () -> {
         // About the observer itself: it subscribes to the scenario's object class.
         subscribe(REPORT + "HLAreportObjectClassSubscription");
         subscribe(REPORT + "HLAreportInteractionSubscription");
         subscribe(REPORT + "HLAreportDirectedInteractionSubscription");
         int before = o.callbacks.size();
         request(REQUEST + "HLArequestSubscriptions", o);
         Map<String, byte[]> report = report(before, REPORT + "HLAreportObjectClassSubscription", o,
               p -> p.get("HLAobjectClass") != null && same(objectClass(p.get("HLAobjectClass")), o.objectClass));
         check(bool(report.get("HLAactive")), "the subscription is reported as passive");
         TreeSet<String> attributes = attributes(report.get("HLAattributeList"));
         check(attributes.equals(hex(o.attributeCups, o.attributeFlavor)), "HLAattributeList is " + attributes);
         info(o, "reportObjectClassSubscription", "HLAmaxUpdateRate=" + Fmt.quote(string(report.get("HLAmaxUpdateRate")))
               + " HLAnumberOfClasses=" + int32(report.get("HLAnumberOfClasses")));
         // One report for each subscribed object class, each with the total (Table 18).
         int total = int32(report.get("HLAnumberOfClasses"));
         List<Map<String, byte[]>> all = reports(before, REPORT + "HLAreportObjectClassSubscription", o, total);
         for (Map<String, byte[]> one : all) {
            check(int32(one.get("HLAnumberOfClasses")) == total, "the reports disagree on HLAnumberOfClasses");
         }
      });
      step(o, "reportInteractionSubscription", () -> {
         int before = o.callbacks.size();
         request(REQUEST + "HLArequestSubscriptions", o);
         Map<String, byte[]> report = report(before, REPORT + "HLAreportInteractionSubscription", o, p -> true);
         Map<String, Boolean> list = interactionSubscriptions(report.get("HLAinteractionClassList"));
         info(o, "reportInteractionSubscription", "HLAinteractionClassList=" + list);
         Boolean active = list.get(Fmt.hex(Fmt.handleBytes(o.interactionClass)));
         check(active != null && active, "the scenario's interaction class is "
               + (active == null ? "missing" : "passive") + " in " + list);
         // The observer also subscribes to the report classes it has asked for so far, and to nothing else.
         TreeSet<String> expected = new TreeSet<>(hex(o.interactionClass));
         for (String name : subscribed) {
            expected.add(Fmt.hex(Fmt.handleBytes(classes.get(name))));
         }
         if (options.mom) {
            expected.add(Fmt.hex(Fmt.handleBytes(o.rti.getInteractionClassHandle(Scenario.MOM_REPORT))));
         }
         check(expected.equals(new TreeSet<>(list.keySet())), "HLAinteractionClassList is " + list.keySet()
               + ", expected " + expected);
      });
      step(o, "reportDirectedInteractionSubscription", () -> {
         int before = o.callbacks.size();
         request(REQUEST + "HLArequestSubscriptions", o);
         // Nothing is subscribed: a NULL response (Table 18, Table 20).
         Map<String, byte[]> report = report(before, REPORT + "HLAreportDirectedInteractionSubscription", o, p -> true);
         check(int32(report.get("HLAnumberOfClasses")) == 0, "HLAnumberOfClasses is "
               + int32(report.get("HLAnumberOfClasses")) + " in a NULL response");
         check(!report.containsKey("HLAobjectClass"), "HLAobjectClass is present in a NULL response");
      });
      step(o, "reportObjectClassPublication", () -> {
         subscribe(REPORT + "HLAreportObjectClassPublication");
         subscribe(REPORT + "HLAreportDirectedInteractionPublication");
         int before = o.callbacks.size();
         request(REQUEST + "HLArequestPublications", s2);
         Map<String, byte[]> report = report(before, REPORT + "HLAreportObjectClassPublication", s2,
               p -> p.get("HLAobjectClass") != null && same(objectClass(p.get("HLAobjectClass")), o.objectClass));
         check(int32(report.get("HLAnumberOfClasses")) == 1, "HLAnumberOfClasses is "
               + int32(report.get("HLAnumberOfClasses")) + ", the subject publishes one object class");
         TreeSet<String> attributes = attributes(report.get("HLAattributeList"));
         info(o, "reportObjectClassPublication", "HLAattributeList=" + attributes);
         // Publishing any attribute of a class includes HLAprivilegeToDeleteObject (5.1.2).
         TreeSet<String> expected = hex(o.attributeCups, o.attributeFlavor,
               o.rti.getAttributeHandle(o.objectClass, "HLAprivilegeToDeleteObject"));
         check(attributes.equals(expected) || attributes.equals(hex(o.attributeCups, o.attributeFlavor)),
               "HLAattributeList is " + attributes + ", expected " + expected);
         Map<String, byte[]> directed = report(before, REPORT + "HLAreportDirectedInteractionPublication", s2,
               p -> true);
         check(int32(directed.get("HLAnumberOfClasses")) == 0, "HLAnumberOfClasses is "
               + int32(directed.get("HLAnumberOfClasses")) + " in a NULL response");
         check(!directed.containsKey("HLAobjectClass"), "HLAobjectClass is present in a NULL response");
      });
   }

   private void counts() {
      String soda = Fmt.hex(Fmt.handleBytes(o.objectClass));
      String served = Fmt.hex(Fmt.handleBytes(o.interactionClass));
      countReport("ObjectInstancesThatCanBeDeleted", s2, false, "HLAobjectInstanceCounts", true, soda, 1);
      countReport("ObjectInstancesUpdated", s2, false, "HLAobjectInstanceCounts", true, soda, 1);
      countReport("UpdatesSent", s2, true, "HLAupdateCounts", true, soda, 1);
      countReport("InteractionsSent", s2, true, "HLAinteractionCounts", false, served, 1);
      countReport("DirectedInteractionsSent", s2, true, "HLAinteractionCounts", false, null, 0);
      if (pair) {
         // About the observer, which received what the subject sent: counted in its own callback log.
         countReport("ObjectInstancesReflected", o, false, "HLAobjectInstanceCounts", true, soda, 1);
         countReport("ReflectionsReceived", o, true, "HLAreflectCounts", true, soda, -1);
         countReport("InteractionsReceived", o, true, "HLAinteractionCounts", false, served, -2);
      }
   }

   /**
    * One HLArequest interaction and its report. {@code expected} is the count for the class {@code key},
    * -1 for the number of reflections and -2 for the number of interactions in the observer's log; a null
    * key expects a NULL response (an empty list).
    */
   private void countReport(String what, Federate about, boolean perTransportation, String parameter,
         boolean objectClasses, String key, int expected) {
      step(o, "report" + what, () -> {
         subscribe(REPORT + "HLAreport" + what);
         int wanted = expected;
         if (expected == -1) {
            wanted = count("reflectAttributeValues", e -> same(e.args[0], o.instance));
         } else if (expected == -2) {
            wanted = count("receiveInteraction", e -> same(e.args[0], o.interactionClass));
         }
         byte[] reliable = Fmt.handleBytes(o.rti.getTransportationTypeHandle("HLAreliable"));
         int before = o.callbacks.size();
         request(REQUEST + "HLArequest" + what, about);
         Map<String, byte[]> report = report(before, REPORT + "HLAreport" + what, about, p -> !perTransportation
               || Arrays.equals(reliable, Fmt.handleBytes(transportation(p.get("HLAtransportation")))));
         Map<String, Integer> counts = classCounts(report.get(parameter), objectClasses);
         info(o, "report" + what, parameter + "=" + counts);
         if (key == null) {
            check(counts.isEmpty(), parameter + " is " + counts + ", expected an empty list");
         } else {
            check(Integer.valueOf(wanted).equals(counts.get(key)), parameter + " has " + counts.get(key)
                  + " for the class " + key + ", expected " + wanted);
         }
         if (perTransportation) {
            // One report for each transportation type (Table 18): HLAbestEffort was not used.
            byte[] bestEffort = Fmt.handleBytes(o.rti.getTransportationTypeHandle("HLAbestEffort"));
            Map<String, byte[]> other = report(before, REPORT + "HLAreport" + what, about,
                  p -> Arrays.equals(bestEffort, Fmt.handleBytes(transportation(p.get("HLAtransportation")))));
            Map<String, Integer> none = classCounts(other.get(parameter), objectClasses);
            check(none.isEmpty(), parameter + " for HLAbestEffort is " + none + ", expected an empty list");
         }
      });
   }

   private void instanceInformation() {
      step(o, "reportObjectInstanceInformation", () -> {
         subscribe(REPORT + "HLAreportObjectInstanceInformation");
         ObjectInstanceHandle instance = o.rti.getObjectInstanceHandle(need(s2.instanceName, "object instance name"));
         int before = o.callbacks.size();
         request(REQUEST + "HLArequestObjectInstanceInformation", s2, "HLAobjectInstance",
               encoders.createHLAobjectInstanceHandle(o.rti, instance).toByteArray());
         Map<String, byte[]> report = report(before, REPORT + "HLAreportObjectInstanceInformation", s2, p -> true);
         HLAobjectInstanceHandle about = encoders.createHLAobjectInstanceHandle(o.rti);
         decode(about, report.get("HLAobjectInstance"), "HLAobjectInstance");
         check(same(about.getValue(), instance), "HLAobjectInstance is " + Fmt.value(about.getValue()));
         check(same(objectClass(report.get("HLAregisteredClass")), o.objectClass), "HLAregisteredClass is "
               + Fmt.value(objectClass(report.get("HLAregisteredClass"))));
         check(same(objectClass(report.get("HLAknownClass")), o.objectClass), "HLAknownClass is "
               + Fmt.value(objectClass(report.get("HLAknownClass"))));
         TreeSet<String> owned = attributes(report.get("HLAownedInstanceAttributeList"));
         TreeSet<String> expected = hex(o.attributeCups, o.attributeFlavor,
               o.rti.getAttributeHandle(o.objectClass, "HLAprivilegeToDeleteObject"));
         check(owned.equals(expected), "HLAownedInstanceAttributeList is " + owned + ", expected " + expected);
      });
   }

   private void modules() {
      step(o, "reportFOMmoduleData", () -> {
         subscribe(REPORT + "HLAreportFOMmoduleData");
         int before = o.callbacks.size();
         // "Order number" (Table 20) is read as a zero-based index into HLAFOMmoduleDesignatorList;
         // the standard gives no base.
         request(REQUEST + "HLArequestFOMmoduleData", s2, "HLAFOMmoduleIndicator",
               encoders.createHLAinteger32BE(0).toByteArray());
         Map<String, byte[]> report = report(before, REPORT + "HLAreportFOMmoduleData", s2, p -> true);
         String data = string(report.get("HLAFOMmoduleData"));
         info(o, "reportFOMmoduleData", "HLAFOMmoduleIndicator=" + int32(report.get("HLAFOMmoduleIndicator"))
               + " HLAFOMmoduleData.length=" + data.length());
         check(int32(report.get("HLAFOMmoduleIndicator")) == 0, "HLAFOMmoduleIndicator is "
               + int32(report.get("HLAFOMmoduleIndicator")));
         check(data.contains("<objectModel") && data.contains("Soda"), "HLAFOMmoduleData (" + data.length()
               + " characters) is not the FOM module of the scenario");
      });
      step(o, "federation.reportFOMmoduleData", () -> {
         subscribe("HLAfederation.HLAreport.HLAreportFOMmoduleData");
         int before = o.callbacks.size();
         send("HLAfederation.HLArequest.HLArequestFOMmoduleData", "HLAFOMmoduleIndicator",
               encoders.createHLAinteger32BE(0).toByteArray());
         Map<String, byte[]> report = report(before, "HLAfederation.HLAreport.HLAreportFOMmoduleData", null, p -> true);
         String data = string(report.get("HLAFOMmoduleData"));
         check(int32(report.get("HLAFOMmoduleIndicator")) == 0, "HLAFOMmoduleIndicator is "
               + int32(report.get("HLAFOMmoduleIndicator")));
         check(data.contains("<objectModel") && data.contains("Soda"), "HLAFOMmoduleData (" + data.length()
               + " characters) is not the FOM module of the scenario");
      });
      step(o, "federation.reportMIMdata", () -> {
         subscribe("HLAfederation.HLAreport.HLAreportMIMdata");
         int before = o.callbacks.size();
         send("HLAfederation.HLArequest.HLArequestMIMdata");
         Map<String, byte[]> report = report(before, "HLAfederation.HLAreport.HLAreportMIMdata", null, p -> true);
         String data = string(report.get("HLAMIMdata"));
         check(data.contains("<objectModel") && data.contains("HLAreportMIMdata"), "HLAMIMdata (" + data.length()
               + " characters) is not a MIM");
      });
   }

   /** The two federation-level requests, and Synchronization Point Achieved on behalf of the subject. */
   private void synchronizationPoints() {
      String points = "HLAfederation.HLAreport.HLAreportSynchronizationPoints";
      String status = "HLAfederation.HLAreport.HLAreportSynchronizationPointStatus";
      step(o, "federation.reportSynchronizationPoints-none", () -> {
         subscribe(points);
         subscribe(status);
         int before = o.callbacks.size();
         send("HLAfederation.HLArequest.HLArequestSynchronizationPoints");
         Map<String, byte[]> report = report(before, points, null, p -> true);
         List<String> labels = strings(report.get("HLAsyncPoints"));
         check(labels.isEmpty(), "HLAsyncPoints is " + labels + " although no point is registered");
      });
      int[] marks = new int[s.federates.size()];
      boolean[] registered = {false};
      step(o, "federation.reportSynchronizationPoints", () -> {
         for (int i = 0; i < marks.length; i++) {
            marks[i] = s.federates.get(i).callbacks.size();
         }
         o.rti.registerFederationSynchronizationPoint(LABEL, tag("momx-sync"));
         for (int i = 0; i < marks.length; i++) {
            await(s.federates.get(i), marks[i], "announceSynchronizationPoint", e -> LABEL.equals(e.args[0]));
         }
         registered[0] = true;
         int before = o.callbacks.size();
         send("HLAfederation.HLArequest.HLArequestSynchronizationPoints");
         Map<String, byte[]> report = report(before, points, null, p -> true);
         List<String> labels = strings(report.get("HLAsyncPoints"));
         check(labels.equals(Arrays.asList(LABEL)), "HLAsyncPoints is " + labels);
      });
      step(o, "federation.reportSynchronizationPointStatus", () -> {
         Scenario.skipUnless(registered[0], "the synchronization point was not registered");
         if (pair) {
            o.rti.synchronizationPointAchieved(LABEL);
         }
         int before = o.callbacks.size();
         send("HLAfederation.HLArequest.HLArequestSynchronizationPointStatus", "HLAsyncPointName",
               encoders.createHLAunicodeString(LABEL).toByteArray());
         Map<String, byte[]> report = report(before, status, null, p -> true);
         check(LABEL.equals(string(report.get("HLAsyncPointName"))), "HLAsyncPointName is "
               + Fmt.quote(string(report.get("HLAsyncPointName"))));
         Map<String, Integer> federates = syncStatus(report.get("HLAsyncPointFederates"));
         info(o, "federation.reportSynchronizationPointStatus", "HLAsyncPointFederates=" + federates);
         // Table 14: 2 MovingToSyncPoint, 3 WaitingForRestOfFederation.
         Map<String, Integer> expected = new TreeMap<>();
         expected.put(Fmt.hex(Fmt.handleBytes(s2.handle)), 2);
         if (pair) {
            expected.put(Fmt.hex(Fmt.handleBytes(o.handle)), 3);
         }
         check(expected.equals(federates), "HLAsyncPointFederates is " + federates + ", expected " + expected);
      });
      step(o, "service.synchronizationPointAchieved", () -> {
         Scenario.skipUnless(registered[0], "the synchronization point was not registered");
         // 11.3 d): as if the subject had invoked the service itself.
         service("HLAsynchronizationPointAchieved", "HLAlabel", encoders.createHLAunicodeString(LABEL).toByteArray());
         for (int i = 0; i < marks.length; i++) {
            CallbackLog.Event event = await(s.federates.get(i), marks[i], "federationSynchronized",
                  e -> LABEL.equals(e.args[0]));
            check(((java.util.Collection<?>) event.args[1]).isEmpty(), "failed-to-synchronize set is "
                  + Fmt.value(event.args[1]));
         }
      });
   }

   // ------------------------------------------------------------------------------------------------
   // HLAadjust
   // ------------------------------------------------------------------------------------------------

   /** HLAsetTiming: periodic updates of the HLAfederate object of the subject, then none. */
   private void timing() {
      step(o, "adjust.setTiming", () -> {
         ObjectInstanceHandle instance = need(subjectInstance, "HLAfederate object instance of the subject");
         AttributeHandle sent = federateAttributes.get("HLAupdatesSent");
         Predicate<CallbackLog.Event> periodic = e -> same(e.args[0], instance) && valueOf(e.args[1], sent) != null;
         // 11.2 a), Table 20: no periodic update before the first HLAsetTiming.
         int quiet = o.callbacks.size();
         flush(o);
         int before = o.callbacks.size();
         long start = System.nanoTime();
         adjust("HLAsetTiming", "HLAreportPeriod", encoders.createHLAinteger32BE(1).toByteArray());
         CallbackLog.Event first = await(o, before, "reflectAttributeValues", periodic);
         long firstAt = System.nanoTime();
         CallbackLog.Event second = await(o, o.callbacks.indexOf(first) + 1, "reflectAttributeValues", periodic);
         long secondAt = System.nanoTime();
         absent(o, quiet, "reflectAttributeValues", e -> o.callbacks.indexOf(e) < before && periodic.test(e),
               "no HLAsetTiming had been sent");
         double gap = (secondAt - firstAt) / 1e9;
         info(o, "adjust.setTiming", "firstAfter=" + (firstAt - start) / 1e9 + "s gap=" + gap + "s");
         check(gap > 0.5 && gap < 2.5, "two periodic updates are " + gap + " s apart, the period is 1 s");
         // A periodic update carries every periodic attribute, and its values are current.
         TreeSet<String> missing = new TreeSet<>();
         for (String name : PERIODIC) {
            if (valueOf(second.args[1], federateAttributes.get(name)) == null) {
               missing.add(name);
            }
         }
         check(missing.isEmpty(), "the periodic update lacks " + missing);
         check(int32(valueOf(second.args[1], sent)) == 1, "HLAupdatesSent is " + int32(valueOf(second.args[1], sent)));
      });
      step(o, "adjust.setTiming-stop", () -> {
         ObjectInstanceHandle instance = need(subjectInstance, "HLAfederate object instance of the subject");
         AttributeHandle sent = federateAttributes.get("HLAupdatesSent");
         adjust("HLAsetTiming", "HLAreportPeriod", encoders.createHLAinteger32BE(0).toByteArray());
         flush(o);
         int before = o.callbacks.size();
         long deadline = System.nanoTime() + 2_500_000_000L;
         while (System.nanoTime() - deadline < 0) {
            s.pump();
         }
         flush(o);
         absent(o, before, "reflectAttributeValues", e -> same(e.args[0], instance)
               && valueOf(e.args[1], sent) != null, "the report period was set to zero 2.5 s ago");
      });
   }

   /** HLAsetSwitches with one parameter (11.4.1 l 2): the switch of the subject changes, the others do not. */
   private void switches() {
      step(o, "adjust.setSwitches", () -> {
         ObjectInstanceHandle instance = need(subjectInstance, "HLAfederate object instance of the subject");
         AttributeHandle attribute = federateAttributes.get("HLAattributeScopeAdvisory");
         boolean initial = s2.rti.getAttributeScopeAdvisorySwitch();
         boolean relevance = s2.rti.getAttributeRelevanceAdvisorySwitch();
         for (boolean value : new boolean[] {!initial, initial}) {
            int before = o.callbacks.size();
            adjust("HLAsetSwitches", "HLAattributeScopeAdvisory",
                  encoders.createHLAinteger32BE(value ? 1 : 0).toByteArray());
            // The attribute is updated when its value changes (update type Conditional, Table 8).
            CallbackLog.Event event = await(o, before, "reflectAttributeValues",
                  e -> same(e.args[0], instance) && valueOf(e.args[1], attribute) != null);
            check((int32(valueOf(event.args[1], attribute)) == 1) == value, "HLAattributeScopeAdvisory is "
                  + int32(valueOf(event.args[1], attribute)) + " after it was set to " + value);
            check(s2.rti.getAttributeScopeAdvisorySwitch() == value, "the Attribute Scope Advisory Switch of the"
                  + " subject reads " + !value + " after HLAsetSwitches set it to " + value);
            check(s2.rti.getAttributeRelevanceAdvisorySwitch() == relevance, "HLAsetSwitches changed a switch"
                  + " whose parameter was not sent");
         }
      });
   }

   // ------------------------------------------------------------------------------------------------
   // HLAservice
   // ------------------------------------------------------------------------------------------------

   private void services() {
      step(o, "service.publishInteractionClass", () -> {
         InteractionClassHandle published = s2.rti.getInteractionClassHandle(CLASS_PUBLISHED_BY_MOM);
         ParameterHandleValueMap none = s2.rti.getParameterHandleValueMapFactory().create(0);
         try {
            s2.rti.sendInteraction(published, none, tag("momx-unpublished"));
            throw new Steps.CheckFailed("the subject sent an interaction of a class it does not publish");
         } catch (InteractionClassNotPublished e) {
            // expected
         }
         service("HLApublishInteractionClass", "HLAinteractionClass",
               encoders.createHLAinteractionClassHandle(o.rti, o.rti.getInteractionClassHandle(CLASS_PUBLISHED_BY_MOM))
                     .toByteArray());
         flush(o);
         s2.rti.sendInteraction(published, none, tag("momx-published"));
         service("HLAunpublishInteractionClass", "HLAinteractionClass",
               encoders.createHLAinteractionClassHandle(o.rti, o.rti.getInteractionClassHandle(CLASS_PUBLISHED_BY_MOM))
                     .toByteArray());
         flush(o);
         try {
            s2.rti.sendInteraction(published, none, tag("momx-unpublished-again"));
            throw new Steps.CheckFailed("the subject still publishes the class after HLAunpublishInteractionClass");
         } catch (InteractionClassNotPublished e) {
            // expected
         }
      });
      if (!pair) {
         return;
      }
      step(o, "service.subscribeInteractionClass", () -> {
         InteractionClassHandle sent = o.rti.getInteractionClassHandle(CLASS_SUBSCRIBED_BY_MOM);
         ParameterHandleValueMap none = o.rti.getParameterHandleValueMapFactory().create(0);
         o.rti.publishInteractionClass(sent);
         byte[] encoded = encoders.createHLAinteractionClassHandle(o.rti, sent).toByteArray();
         int before = s2.callbacks.size();
         o.rti.sendInteraction(sent, none, tag("momx-before"));
         service("HLAsubscribeInteractionClass", "HLAinteractionClass", encoded, "HLAactive",
               encoders.createHLAboolean(true).toByteArray());
         flush(o);
         o.rti.sendInteraction(sent, none, tag("momx-subscribed"));
         CallbackLog.Event event = await(s2, before, "receiveInteraction", e -> same(e.args[0], sent));
         Scenario.checkBytes("user-supplied tag", tag("momx-subscribed"), (byte[]) event.args[2]);
         check(same(event.args[4], o.handle), "producing federate is " + Fmt.value(event.args[4]));
         int after = s2.callbacks.size();
         service("HLAunsubscribeInteractionClass", "HLAinteractionClass", encoded);
         flush(o);
         o.rti.sendInteraction(sent, none, tag("momx-unsubscribed"));
         flush(s2);
         absent(s2, after, "receiveInteraction", e -> same(e.args[0], sent), "HLAunsubscribeInteractionClass was sent");
      });
   }

   // ------------------------------------------------------------------------------------------------
   // Exceptions and service reports
   // ------------------------------------------------------------------------------------------------

   private void momExceptions() {
      String exception = REPORT + "HLAreportMOMexception";
      step(o, "reportMOMexception-missingParameter", () -> {
         subscribe(exception);
         subscribe(REPORT + "HLAreportObjectInstanceInformation");
         int before = o.callbacks.size();
         // HLAobjectInstance is missing.
         request(REQUEST + "HLArequestObjectInstanceInformation", s2);
         Map<String, byte[]> report = report(before, exception, null, p -> true);
         info(o, "reportMOMexception-missingParameter", "HLAfederate="
               + Fmt.hex(s.decodedFederate(o, report.get("HLAfederate"))) + " HLAservice="
               + Fmt.quote(string(report.get("HLAservice"))) + " HLAexception="
               + Fmt.quote(string(report.get("HLAexception"))));
         check((INTERACTIONS + REQUEST + "HLArequestObjectInstanceInformation").equals(string(report.get("HLAservice"))),
               "HLAservice is " + Fmt.quote(string(report.get("HLAservice")))
                     + ", expected the fully qualified name of the class of the interaction that was sent");
         check(bool(report.get("HLAparameterError")), "HLAparameterError is false for a missing parameter");
         check(!string(report.get("HLAexception")).isEmpty(), "HLAexception is empty");
         flush(o);
         absent(o, before, "receiveInteraction", e -> same(e.args[0],
               classes.get(REPORT + "HLAreportObjectInstanceInformation")), "the request lacked a parameter");
      });
      step(o, "reportMOMexception-precondition", () -> {
         subscribe(exception);
         int before = o.callbacks.size();
         // No such synchronization point is announced to the subject (4.17).
         service("HLAsynchronizationPointAchieved", "HLAlabel",
               encoders.createHLAunicodeString("InteropNoSuchPoint").toByteArray());
         Map<String, byte[]> report = report(before, exception, null, p -> true);
         info(o, "reportMOMexception-precondition", "HLAfederate="
               + Fmt.hex(s.decodedFederate(o, report.get("HLAfederate"))) + " HLAservice="
               + Fmt.quote(string(report.get("HLAservice"))) + " HLAexception="
               + Fmt.quote(string(report.get("HLAexception"))));
         check((INTERACTIONS + SERVICE + "HLAsynchronizationPointAchieved").equals(string(report.get("HLAservice"))),
               "HLAservice is " + Fmt.quote(string(report.get("HLAservice")))
                     + ", expected the fully qualified name of the HLAservice interaction that was sent");
         check(!bool(report.get("HLAparameterError")), "HLAparameterError is true although every parameter was sent");
         check(!string(report.get("HLAexception")).isEmpty(), "HLAexception is empty");
      });
   }

   /** 11.5: HLAreportException while the Exception Reporting Switch of the subject is enabled. */
   private void exceptionReports() {
      step(o, "reportException", () -> {
         subscribe(REPORT + "HLAreportException");
         s2.rti.setExceptionReportingSwitch(true);
         check(s2.rti.getExceptionReportingSwitch(), "the Exception Reporting Switch reads false after it was enabled");
         int before = o.callbacks.size();
         try {
            s2.rti.getObjectClassHandle("InteropNoSuchClass");
            throw new Steps.CheckFailed("an unknown object class name has a handle");
         } catch (NameNotFound e) {
            // expected
         }
         Map<String, byte[]> report = report(before, REPORT + "HLAreportException", s2, p -> true);
         info(o, "reportException", "HLAservice=" + Fmt.quote(string(report.get("HLAservice"))) + " HLAexception="
               + Fmt.quote(string(report.get("HLAexception"))));
         check("GetObjectClassHandle".equalsIgnoreCase(string(report.get("HLAservice"))), "HLAservice is "
               + Fmt.quote(string(report.get("HLAservice"))));
         check(string(report.get("HLAexception")).contains("NameNotFound"), "HLAexception is "
               + Fmt.quote(string(report.get("HLAexception"))));
         s2.rti.setExceptionReportingSwitch(false);
         int after = o.callbacks.size();
         try {
            s2.rti.getObjectClassHandle("InteropNoSuchClass");
         } catch (NameNotFound e) {
            // expected
         }
         flush(o);
         absent(o, after, "receiveInteraction", e -> same(e.args[0], classes.get(REPORT + "HLAreportException")),
               "the Exception Reporting Switch is disabled");
      });
   }

   /** 11.5: HLAreportServiceInvocation while the Service Reporting Switch of the subject is enabled. */
   private void serviceReports() {
      String invocation = REPORT + "HLAreportServiceInvocation";
      step(o, "reportServiceInvocation-subscribed", () -> {
         subscribe(invocation);
         // 11.5: a federate subscribed to the class cannot set its own Service Reporting Switch.
         try {
            o.rti.setServiceReportingSwitch(true);
            throw new Steps.CheckFailed("a federate subscribed to HLAreportServiceInvocation enabled its own"
                  + " Service Reporting Switch");
         } catch (RTIexception e) {
            info(o, "reportServiceInvocation-subscribed", "exception=" + e.getClass().getSimpleName());
            check(e.getClass().getSimpleName().equals("ReportServiceInvocationsAreSubscribed"), "the exception is "
                  + e.getClass().getSimpleName());
         }
         check(!o.rti.getServiceReportingSwitch(), "the switch reads true after the refused change");
      });
      if (!pair) {
         return;
      }
      step(o, "reportServiceInvocation", () -> {
         Scenario.skipUnless(subscribed.contains(invocation), "the subscription failed");
         int before = o.callbacks.size();
         adjust("HLAsetSwitches", "HLAserviceReporting", encoders.createHLAinteger32BE(1).toByteArray());
         flush(o);
         check(s2.rti.getServiceReportingSwitch(), "the Service Reporting Switch of the subject reads false after"
               + " HLAsetSwitches enabled it");
         String name = s2.rti.getObjectInstanceName(s2.instance);
         try {
            s2.rti.getObjectClassHandle("InteropNoSuchClass");
         } catch (NameNotFound e) {
            // expected
         }
         s2.rti.setServiceReportingSwitch(false);
         Map<String, byte[]> good = report(before, invocation, s2,
               p -> "GetObjectInstanceName".equalsIgnoreCase(string(p.get("HLAservice"))));
         Map<String, byte[]> bad = report(before, invocation, s2,
               p -> "GetObjectClassHandle".equalsIgnoreCase(string(p.get("HLAservice"))));
         List<String[]> supplied = arguments(good.get("HLAsuppliedArguments"));
         String[] returned = argument(good.get("HLAreturnedArgument"));
         info(o, "reportServiceInvocation", "HLAservice=" + Fmt.quote(string(good.get("HLAservice")))
               + " HLAserviceType=" + int16(good.get("HLAserviceType")) + " HLAsuppliedArguments=" + text(supplied)
               + " HLAreturnedArgument=" + Arrays.toString(returned) + " HLAserialNumber="
               + int32(good.get("HLAserialNumber")));
         check("GetObjectInstanceName".equals(string(good.get("HLAservice"))), "HLAservice is "
               + Fmt.quote(string(good.get("HLAservice"))) + ", expected the service title in upper camel case");
         check(int16(good.get("HLAserviceType")) == 6, "HLAserviceType is " + int16(good.get("HLAserviceType"))
               + ", expected 6 (SupportServices)");
         check(bool(good.get("HLAsuccessIndicator")), "HLAsuccessIndicator is false for a successful invocation");
         check(string(good.get("HLAexception")).isEmpty(), "HLAexception is "
               + Fmt.quote(string(good.get("HLAexception"))) + " for a successful invocation");
         // 11.5.1: as many elements as the service has arguments; types of Table 14 (37 ObjectInstanceHandle,
         // 53 String, 34 Null); a String value is delimited with quotation marks.
         check(supplied.size() == 1, supplied.size() + " supplied arguments, the service has one");
         check("37".equals(supplied.get(0)[0]), "the supplied argument has the type " + supplied.get(0)[0]
               + ", expected 37 (ObjectInstanceHandle)");
         check("53".equals(returned[0]), "the returned argument has the type " + returned[0] + ", expected 53 (String)");
         check(('"' + name + '"').equals(returned[2]), "the returned argument value is " + returned[2]
               + ", expected \"" + name + "\"");
         List<String[]> badSupplied = arguments(bad.get("HLAsuppliedArguments"));
         String[] badReturned = argument(bad.get("HLAreturnedArgument"));
         info(o, "reportServiceInvocation", "HLAservice=" + Fmt.quote(string(bad.get("HLAservice")))
               + " HLAsuppliedArguments=" + text(badSupplied) + " HLAreturnedArgument=" + Arrays.toString(badReturned)
               + " HLAexception=" + Fmt.quote(string(bad.get("HLAexception"))) + " HLAserialNumber="
               + int32(bad.get("HLAserialNumber")));
         check(!bool(bad.get("HLAsuccessIndicator")), "HLAsuccessIndicator is true for a failed invocation");
         check(string(bad.get("HLAexception")).contains("NameNotFound"), "HLAexception is "
               + Fmt.quote(string(bad.get("HLAexception"))));
         check("34".equals(badReturned[0]), "the returned argument of a failed invocation has the type "
               + badReturned[0] + ", expected 34 (Null)");
         check(badSupplied.size() == 1 && "53".equals(badSupplied.get(0)[0])
               && "\"InteropNoSuchClass\"".equals(badSupplied.get(0)[2]), "the supplied arguments are "
               + text(badSupplied) + ", expected one String \"InteropNoSuchClass\"");
         check(int32(bad.get("HLAserialNumber")) == int32(good.get("HLAserialNumber")) + 1, "serial numbers "
               + int32(good.get("HLAserialNumber")) + " and " + int32(bad.get("HLAserialNumber"))
               + " for two consecutive invocations");
         // Every report of the series: numbered from zero without a gap (Table 20).
         flush(o);
         List<Integer> serials = new ArrayList<>();
         List<String> names = new ArrayList<>();
         InteractionClassHandle handle = classes.get(invocation);
         o.callbacks.find(before, "receiveInteraction", e -> {
            if (same(e.args[0], handle)) {
               try {
                  Map<String, byte[]> p = parameters(handle, e.args[1]);
                  serials.add(int32(p.get("HLAserialNumber")));
                  names.add(string(p.get("HLAservice")));
               } catch (Exception ignored) {
                  serials.add(-1);
               }
            }
            return false;
         });
         info(o, "reportServiceInvocation", "services=" + names + " serials=" + serials);
         for (int i = 0; i < serials.size(); i++) {
            check(serials.get(i) == i, "the serial numbers of the reports are " + serials + ", expected 0, 1, 2...");
         }
         int after = o.callbacks.size();
         s2.rti.getObjectInstanceName(s2.instance);
         flush(o);
         absent(o, after, "receiveInteraction", e -> same(e.args[0], handle), "the Service Reporting Switch is disabled");
      });
   }

   // ------------------------------------------------------------------------------------------------
   // Sending and receiving MOM interactions
   // ------------------------------------------------------------------------------------------------

   private InteractionClassHandle handle(String name) throws Exception {
      InteractionClassHandle handle = classes.get(name);
      if (handle == null) {
         handle = o.rti.getInteractionClassHandle(INTERACTIONS + name);
         classes.put(name, handle);
      }
      return handle;
   }

   private void subscribe(String name) throws Exception {
      if (!subscribed.contains(name)) {
         o.rti.subscribeInteractionClass(handle(name));
         subscribed.add(name);
      }
   }

   /** Sends a MOM interaction; {@code parameters} alternates parameter names and encoded values. */
   private void send(String name, Object... parameters) throws Exception {
      InteractionClassHandle handle = handle(name);
      if (published.add(name)) {
         o.rti.publishInteractionClass(handle);
      }
      ParameterHandleValueMap values = o.rti.getParameterHandleValueMapFactory().create(parameters.length / 2);
      for (int i = 0; i < parameters.length; i += 2) {
         values.put(o.rti.getParameterHandle(handle, (String) parameters[i]), (byte[]) parameters[i + 1]);
      }
      o.rti.sendInteraction(handle, values, tag("momx"));
   }

   /** Sends an HLAfederate interaction about a federate. */
   private void request(String name, Federate about, Object... parameters) throws Exception {
      Object[] all = new Object[parameters.length + 2];
      all[0] = "HLAfederate";
      all[1] = encoders.createHLAfederateHandle(o.rti, o.rti.getFederateHandle(about.name)).toByteArray();
      System.arraycopy(parameters, 0, all, 2, parameters.length);
      send(name, all);
   }

   private void service(String name, Object... parameters) throws Exception {
      request(SERVICE + name, s2, parameters);
   }

   private void adjust(String name, Object... parameters) throws Exception {
      request(ADJUST + name, s2, parameters);
   }

   /** The parameters of a received interaction by name. */
   private Map<String, byte[]> parameters(InteractionClassHandle handle, Object map) throws Exception {
      Map<String, byte[]> named = new TreeMap<>();
      for (Map.Entry<?, ?> entry : ((Map<?, ?>) map).entrySet()) {
         named.put(o.rti.getParameterName(handle, (ParameterHandle) entry.getKey()), (byte[]) entry.getValue());
      }
      return named;
   }

   /**
    * Waits for a report of the given class that is about the given federate (null: a federation-level
    * report or one whose federate is not checked) and passes the test.
    */
   private Map<String, byte[]> report(int from, String name, Federate about, ReportTest test) throws Exception {
      InteractionClassHandle handle = handle(name);
      byte[] wanted = about == null ? null : Fmt.handleBytes(about.handle);
      Exception[] problem = {null};
      CallbackLog.Event event = await(o, from, "receiveInteraction", e -> {
         if (!same(e.args[0], handle)) {
            return false;
         }
         try {
            Map<String, byte[]> p = parameters(handle, e.args[1]);
            return (wanted == null || Arrays.equals(wanted, s.decodedFederate(o, p.get("HLAfederate")))) && test.test(p);
         } catch (Exception x) {
            problem[0] = x;
            return false;
         }
      });
      if (problem[0] != null) {
         throw problem[0];
      }
      // 11.4.1 g): the RTI provides no user-supplied tag; MOM interactions are receive ordered.
      check(event.args.length == 6, "a MOM report was delivered with a timestamp");
      return parameters(handle, event.args[1]);
   }

   /** Waits until {@code expected} reports of the class about the federate have arrived. */
   private List<Map<String, byte[]>> reports(int from, String name, Federate about, int expected) throws Exception {
      InteractionClassHandle handle = handle(name);
      byte[] wanted = Fmt.handleBytes(about.handle);
      long deadline = System.nanoTime() + (long) (options.waitSeconds * 1e9);
      while (true) {
         List<Map<String, byte[]>> all = new ArrayList<>();
         Exception[] problem = {null};
         o.callbacks.find(from, "receiveInteraction", e -> {
            if (same(e.args[0], handle)) {
               try {
                  Map<String, byte[]> p = parameters(handle, e.args[1]);
                  if (Arrays.equals(wanted, s.decodedFederate(o, p.get("HLAfederate")))) {
                     all.add(p);
                  }
               } catch (Exception x) {
                  problem[0] = x;
               }
            }
            return false;
         });
         if (problem[0] != null) {
            throw problem[0];
         }
         if (all.size() == expected) {
            flush(o);
            int[] count = {0};
            o.callbacks.find(from, "receiveInteraction", e -> {
               count[0] += same(e.args[0], handle) ? 1 : 0;
               return false;
            });
            check(count[0] == expected, count[0] + " reports of " + name + ", HLAnumberOfClasses is " + expected);
            return all;
         }
         if (all.size() > expected || System.nanoTime() - deadline > 0) {
            throw new TimeoutException(all.size() + " reports of " + name + " within " + options.waitSeconds
                  + " s, HLAnumberOfClasses is " + expected);
         }
         s.pump();
      }
   }

   /** Every listed attribute of one object instance, from the reflections at or after {@code from}. */
   private Map<String, byte[]> values(int from, ObjectInstanceHandle instance, Map<String, AttributeHandle> attributes)
         throws Exception {
      Map<String, byte[]> values = new TreeMap<>();
      long deadline = System.nanoTime() + (long) (options.waitSeconds * 1e9);
      while (true) {
         o.callbacks.find(from, "reflectAttributeValues", e -> {
            if (same(e.args[0], instance)) {
               for (Map.Entry<String, AttributeHandle> entry : attributes.entrySet()) {
                  byte[] value = valueOf(e.args[1], entry.getValue());
                  if (value != null) {
                     values.put(entry.getKey(), value);
                  }
               }
            }
            return false;
         });
         if (values.size() == attributes.size()) {
            return values;
         }
         if (System.nanoTime() - deadline > 0) {
            TreeSet<String> missing = new TreeSet<>(attributes.keySet());
            missing.removeAll(values.keySet());
            throw new TimeoutException("no value within " + options.waitSeconds + " s for " + missing);
         }
         s.pump();
      }
   }

   private int count(String callback, Predicate<CallbackLog.Event> test) {
      int[] count = {0};
      o.callbacks.find(0, callback, e -> {
         count[0] += test.test(e) ? 1 : 0;
         return false;
      });
      return count[0];
   }

   // ------------------------------------------------------------------------------------------------
   // Decoding with the encoders of the client library
   // ------------------------------------------------------------------------------------------------

   /** Decodes and requires that the value has no byte beyond what the decoder consumed. */
   private static <T extends DataElement> T decode(T element, byte[] value, String what) throws Exception {
      check(value != null, "no value for " + what);
      try {
         element.decode(value);
      } catch (Exception e) {
         throw new Steps.CheckFailed(what + " cannot be decoded from 0x" + Fmt.hex(value) + ": " + e);
      }
      check(element.getEncodedLength() == value.length, what + " has " + value.length + " bytes, the decoder used "
            + element.getEncodedLength() + ": 0x" + (value.length > 64 ? Fmt.hex(Arrays.copyOf(value, 64)) + "..."
                  : Fmt.hex(value)));
      return element;
   }

   private String string(byte[] value) throws Exception {
      return decode(encoders.createHLAunicodeString(), value, "an HLAunicodeString").getValue();
   }

   private boolean bool(byte[] value) throws Exception {
      return decode(encoders.createHLAboolean(), value, "an HLAboolean").getValue();
   }

   private int int32(byte[] value) throws Exception {
      return decode(encoders.createHLAinteger32BE(), value, "an HLAinteger32BE").getValue();
   }

   private int int16(byte[] value) throws Exception {
      return decode(encoders.createHLAinteger16BE(), value, "an HLAinteger16BE").getValue();
   }

   private byte[] opaque(byte[] value) throws Exception {
      return decode(encoders.createHLAopaqueData(), value, "a byte array").getValue();
   }

   /** An HLAlogicalTime value, or null when it is undefined (an empty array). */
   @SuppressWarnings({"rawtypes", "unchecked"})
   private Object time(byte[] value) throws Exception {
      if (opaque(value).length == 0) {
         return null;
      }
      HLAlogicalTime element = encoders.createHLAlogicalTime(o.rti);
      decode((DataElement) element, value, "an HLAlogicalTime");
      Object time = element.getValue();
      check(time instanceof HLAfloat64Time || time instanceof HLAinteger64Time, "unexpected time " + time);
      return time;
   }

   /** An HLAtimeInterval value, or null when it is undefined (an empty array). */
   @SuppressWarnings({"rawtypes", "unchecked"})
   private Object interval(byte[] value) throws Exception {
      if (opaque(value).length == 0) {
         return null;
      }
      HLAlogicalTimeInterval element = encoders.createHLAlogicalTimeInterval(o.rti);
      decode((DataElement) element, value, "an HLAtimeInterval");
      return element.getValue();
   }

   private Object objectClass(byte[] value) throws Exception {
      return decode(encoders.createHLAobjectClassHandle(o.rti), value, "an HLAobjectClassHandle").getValue();
   }

   private Object transportation(byte[] value) throws Exception {
      return decode(encoders.createHLAtransportationTypeHandle(o.rti), value, "an HLAtransportationTypeHandle")
            .getValue();
   }

   private List<String> strings(byte[] value) throws Exception {
      DataElementFactory<HLAunicodeString> factory = i -> encoders.createHLAunicodeString();
      HLAvariableArray<HLAunicodeString> array = encoders.createHLAvariableArray(factory);
      decode(array, value, "an array of HLAunicodeString");
      List<String> list = new ArrayList<>();
      for (HLAunicodeString one : array) {
         list.add(one.getValue());
      }
      return list;
   }

   private TreeSet<String> federates(byte[] value) throws Exception {
      DataElementFactory<HLAfederateHandle> factory = i -> encoders.createHLAfederateHandle(o.rti);
      HLAvariableArray<HLAfederateHandle> array = encoders.createHLAvariableArray(factory);
      decode(array, value, "an array of HLAfederateHandle");
      TreeSet<String> set = new TreeSet<>();
      for (HLAfederateHandle one : array) {
         set.add(Fmt.hex(Fmt.handleBytes(one.getValue())));
      }
      check(set.size() == array.size(), "a federate is listed twice");
      return set;
   }

   private TreeSet<String> attributes(byte[] value) throws Exception {
      DataElementFactory<HLAattributeHandle> factory = i -> encoders.createHLAattributeHandle(o.rti);
      HLAvariableArray<HLAattributeHandle> array = encoders.createHLAvariableArray(factory);
      decode(array, value, "an HLAattributeHandleList");
      TreeSet<String> set = new TreeSet<>();
      for (HLAattributeHandle one : array) {
         set.add(Fmt.hex(Fmt.handleBytes(one.getValue())));
      }
      check(set.size() == array.size(), "an attribute is listed twice");
      return set;
   }

   /** HLAobjectClassBasedCounts or HLAinteractionCounts: class handle (hexadecimal) to count. */
   private Map<String, Integer> classCounts(byte[] value, boolean objectClasses) throws Exception {
      DataElementFactory<HLAfixedRecord> factory = i -> {
         HLAfixedRecord record = encoders.createHLAfixedRecord();
         record.add(objectClasses ? encoders.createHLAobjectClassHandle(o.rti)
               : encoders.createHLAinteractionClassHandle(o.rti));
         record.add(encoders.createHLAinteger32BE());
         return record;
      };
      HLAvariableArray<HLAfixedRecord> array = encoders.createHLAvariableArray(factory);
      decode(array, value, objectClasses ? "an HLAobjectClassBasedCounts" : "an HLAinteractionCounts");
      Map<String, Integer> counts = new TreeMap<>();
      for (HLAfixedRecord record : array) {
         Object handle = objectClasses ? ((HLAobjectClassHandle) record.get(0)).getValue()
               : ((HLAinteractionClassHandle) record.get(0)).getValue();
         Integer old = counts.put(Fmt.hex(Fmt.handleBytes(handle)), ((HLAinteger32BE) record.get(1)).getValue());
         check(old == null, "a class is listed twice");
      }
      return counts;
   }

   /** HLAinteractionSubList: interaction class handle (hexadecimal) to the active indicator. */
   private Map<String, Boolean> interactionSubscriptions(byte[] value) throws Exception {
      DataElementFactory<HLAfixedRecord> factory = i -> {
         HLAfixedRecord record = encoders.createHLAfixedRecord();
         record.add(encoders.createHLAinteractionClassHandle(o.rti));
         record.add(encoders.createHLAboolean());
         return record;
      };
      HLAvariableArray<HLAfixedRecord> array = encoders.createHLAvariableArray(factory);
      decode(array, value, "an HLAinteractionSubList");
      Map<String, Boolean> list = new TreeMap<>();
      for (HLAfixedRecord record : array) {
         list.put(Fmt.hex(Fmt.handleBytes(((HLAinteractionClassHandle) record.get(0)).getValue())),
               ((HLAboolean) record.get(1)).getValue());
      }
      return list;
   }

   /** HLAsyncPointFederateList: federate handle (hexadecimal) to HLAsyncPointStatus. */
   private Map<String, Integer> syncStatus(byte[] value) throws Exception {
      DataElementFactory<HLAfixedRecord> factory = i -> {
         HLAfixedRecord record = encoders.createHLAfixedRecord();
         record.add(encoders.createHLAfederateHandle(o.rti));
         record.add(encoders.createHLAinteger32BE());
         return record;
      };
      HLAvariableArray<HLAfixedRecord> array = encoders.createHLAvariableArray(factory);
      decode(array, value, "an HLAsyncPointFederateList");
      Map<String, Integer> list = new TreeMap<>();
      for (HLAfixedRecord record : array) {
         list.put(Fmt.hex(Fmt.handleBytes(((HLAfederateHandle) record.get(0)).getValue())),
               ((HLAinteger32BE) record.get(1)).getValue());
      }
      return list;
   }

   private HLAfixedRecord argumentRecord() {
      HLAfixedRecord record = encoders.createHLAfixedRecord();
      record.add(encoders.createHLAinteger32BE());
      record.add(encoders.createHLAunicodeString());
      record.add(encoders.createHLAunicodeString());
      return record;
   }

   private static String[] fields(HLAfixedRecord record) {
      return new String[] {String.valueOf(((HLAinteger32BE) record.get(0)).getValue()),
         ((HLAunicodeString) record.get(1)).getValue(), ((HLAunicodeString) record.get(2)).getValue()};
   }

   /** An HLAargument: type (number of Table 14), name, value. */
   private String[] argument(byte[] value) throws Exception {
      return fields(decode(argumentRecord(), value, "an HLAargument"));
   }

   private List<String[]> arguments(byte[] value) throws Exception {
      DataElementFactory<HLAfixedRecord> factory = i -> argumentRecord();
      HLAvariableArray<HLAfixedRecord> array = encoders.createHLAvariableArray(factory);
      decode(array, value, "an HLAargumentList");
      List<String[]> list = new ArrayList<>();
      for (HLAfixedRecord record : array) {
         list.add(fields(record));
      }
      return list;
   }

   private static String text(List<String[]> arguments) {
      List<String> list = new ArrayList<>();
      for (String[] argument : arguments) {
         list.add(Arrays.toString(argument));
      }
      return list.toString();
   }

   private void checkSwitch(String name, Map<String, byte[]> values, boolean expected) throws Exception {
      int value = int32(values.get(name));
      check(value == 0 || value == 1, name + " is " + value + ", not an HLAswitch value");
      check((value == 1) == expected, name + " is " + (value == 1 ? "Enabled" : "Disabled") + ", the service says "
            + expected);
   }

   private void counter(Map<String, byte[]> values, String name, int expected) throws Exception {
      check(int32(values.get(name)) == expected, name + " is " + int32(values.get(name)) + ", expected " + expected);
   }

   /** HLAresignAction (Table 14). */
   private static int resignAction(ResignAction action) {
      switch (action) {
         case UNCONDITIONALLY_DIVEST_ATTRIBUTES:
            return 0;
         case DELETE_OBJECTS:
            return 1;
         case CANCEL_PENDING_OWNERSHIP_ACQUISITIONS:
            return 2;
         case DELETE_OBJECTS_THEN_DIVEST:
            return 3;
         case CANCEL_THEN_DELETE_THEN_DIVEST:
            return 4;
         default:
            return 5;
      }
   }
}
