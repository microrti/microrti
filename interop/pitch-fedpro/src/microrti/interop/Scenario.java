package microrti.interop;

import hla.rti1516_2025.AttributeHandle;
import hla.rti1516_2025.AttributeHandleSet;
import hla.rti1516_2025.AttributeHandleValueMap;
import hla.rti1516_2025.CallbackModel;
import hla.rti1516_2025.ConfigurationResult;
import hla.rti1516_2025.FederateHandle;
import hla.rti1516_2025.InteractionClassHandle;
import hla.rti1516_2025.MessageRetractionReturn;
import hla.rti1516_2025.ObjectClassHandle;
import hla.rti1516_2025.ObjectInstanceHandle;
import hla.rti1516_2025.OrderType;
import hla.rti1516_2025.ParameterHandle;
import hla.rti1516_2025.ParameterHandleValueMap;
import hla.rti1516_2025.ResignAction;
import hla.rti1516_2025.RtiConfiguration;
import hla.rti1516_2025.RtiFactory;
import hla.rti1516_2025.encoding.DataElementFactory;
import hla.rti1516_2025.encoding.EncoderFactory;
import hla.rti1516_2025.encoding.HLAfixedRecord;
import hla.rti1516_2025.encoding.HLAinteractionClassHandle;
import hla.rti1516_2025.encoding.HLAunicodeString;
import hla.rti1516_2025.encoding.HLAvariableArray;
import hla.rti1516_2025.exceptions.CallNotAllowedFromWithinCallback;
import hla.rti1516_2025.exceptions.ConnectionFailed;
import hla.rti1516_2025.exceptions.RTIexception;
import hla.rti1516_2025.time.LogicalTime;

import java.io.File;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.Map;
import java.util.TreeSet;
import java.util.concurrent.TimeoutException;
import java.util.function.Predicate;

/**
 * The scripted scenario, written against the standard {@code hla.rti1516_2025} API only. It uses the
 * Restaurant sample FOM module: object class {@value #OBJECT_CLASS} (one inherited and one own
 * attribute) and interaction class {@value #INTERACTION_CLASS} (three parameters).
 */
final class Scenario {
   static final String OBJECT_CLASS = "HLAobjectRoot.Food.Drink.Soda";
   static final String ATTRIBUTE_CUPS = "NumberCups";
   static final String ATTRIBUTE_FLAVOR = "Flavor";
   static final String INTERACTION_CLASS = "HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed";
   static final String PARAMETER_TEMPERATURE = "TemperatureOk";
   static final String PARAMETER_ACCURACY = "AccuracyOk";
   static final String PARAMETER_TIMELINESS = "TimelinessOk";
   static final String SYNCHRONIZATION_POINT = "InteropReady";
   static final String FEDERATE_TYPE = "PitchFedProInterop";
   static final long LOOKAHEAD = 1;
   static final String MOM_FEDERATE_CLASS = "HLAobjectRoot.HLAmanager.HLAfederate";
   static final String MOM_FEDERATE_HANDLE = "HLAfederateHandle";
   static final String MOM_FEDERATE_NAME = "HLAfederateName";
   static final String MOM_FEDERATE_TYPE = "HLAfederateType";
   static final String MOM_REQUEST = "HLAinteractionRoot.HLAmanager.HLAfederate.HLArequest.HLArequestPublications";
   static final String MOM_REPORT =
         "HLAinteractionRoot.HLAmanager.HLAfederate.HLAreport.HLAreportInteractionPublication";
   static final String MOM_PARAMETER_FEDERATE = "HLAfederate";
   static final String MOM_PARAMETER_CLASS_LIST = "HLAinteractionClassList";

   private static final byte[] TAG_UPDATE = "update-1".getBytes(StandardCharsets.US_ASCII);
   private static final byte[] TAG_INTERACTION = "interaction-1".getBytes(StandardCharsets.US_ASCII);
   private static final byte[] TAG_TIMED = "interaction-timed".getBytes(StandardCharsets.US_ASCII);
   private static final byte[] TAG_DELETE = "delete-1".getBytes(StandardCharsets.US_ASCII);
   private static final byte[] TAG_SYNC = "sync-1".getBytes(StandardCharsets.US_ASCII);
   private static final byte[] TAG_MOM_UPDATE = "mom-update".getBytes(StandardCharsets.US_ASCII);
   private static final byte[] TAG_MOM_REQUEST = "mom-request".getBytes(StandardCharsets.US_ASCII);

   final Options options;
   final Steps steps;
   private final RtiFactory factory;
   final EncoderFactory encoders;
   final List<Federate> federates = new ArrayList<>();
   final byte[] cups;
   final byte[] flavor;
   final byte[] temperature;
   final byte[] accuracy;
   final byte[] timeliness;
   /** The federate that created the federation execution, until the execution is destroyed. */
   private Federate creator;
   private volatile Throwable crash;

   Scenario(Options options, Steps steps, RtiFactory factory) throws Exception {
      this.options = options;
      this.steps = steps;
      this.factory = factory;
      encoders = factory.getEncoderFactory();
      cups = encoders.createHLAunsignedInteger16BE((short) 3).toByteArray();
      flavor = encoders.createHLAinteger32BE(102).toByteArray();
      temperature = serviceStat(encoders, true, true, false);
      accuracy = serviceStat(encoders, true, false, true);
      timeliness = encoders.createHLAboolean(true).toByteArray();
   }

   private static byte[] serviceStat(EncoderFactory encoders, boolean entree, boolean veggy1, boolean veggy2)
         throws Exception {
      HLAfixedRecord record = encoders.createHLAfixedRecord();
      record.add(encoders.createHLAboolean(entree));
      record.add(encoders.createHLAboolean(veggy1));
      record.add(encoders.createHLAboolean(veggy2));
      return record.toByteArray();
   }

   /** An error of the harness itself (not of a step), or null. */
   Throwable crash() {
      return crash;
   }

   void run() {
      try {
         if (options.pair) {
            pair();
         } else {
            single();
         }
      } catch (Steps.Abort e) {
         // strict run: stop at the first failure
      } catch (Exception | LinkageError e) {
         crash = e;
      } finally {
         // On a thread of its own: the client library keeps the thread on which it failed to deliver a
         // callback marked as "inside a callback" and then refuses every further call from it.
         Thread cleaner = new Thread(() -> {
            try {
               cleanup();
            } catch (Steps.Abort e) {
               // the run was abandoned after a time-out
            }
         }, "cleanup");
         cleaner.setDaemon(true);
         cleaner.start();
         try {
            cleaner.join();
         } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
         }
      }
   }

   // ------------------------------------------------------------------------------------------------
   // Scenarios
   // ------------------------------------------------------------------------------------------------

   private void single() throws Exception {
      Federate f = federate("", "Interop");
      connect(f);
      listFederationExecutions(f);
      createFederationExecution(f);
      join(f);
      handles(f);
      publishObjectClass(f);
      subscribeObjectClass(f);
      publishInteractionClass(f);
      subscribeInteractionClass(f);
      register(f);
      update(f);
      send(f);
      if (options.mom) {
         mom(f, f);
      }
      MomExt momExt = options.momExt ? new MomExt(this, f, f) : null;
      if (momExt != null) {
         momExt.run();
      }
      if (options.sync) {
         synchronize(f);
      }
      if (options.save) {
         new SaveRestore(this, f, null).run();
         if (momExt != null) {
            momExt.afterSave();
         }
      }
      evoke();
      if (options.time) {
         // A lone constrained regulator cannot advance when Non-Regulated Grant is disabled (8.1.6).
         // The pair scenario tests the constrained case with a separate regulator.
         enableTimeRegulation(f);
         for (int i = 1; i <= options.timeSteps; i++) {
            advance(f, LOOKAHEAD, "-" + i);
         }
         steps.step(f.prefix + "queryLogicalTime", () -> {
            needJoined(f);
            long expected = need(f.now, "logical time");
            LogicalTime<?, ?> time = f.rti.queryLogicalTime();
            check(TimeKit.value(time) == expected, "logical time is " + Fmt.value(time) + ", expected " + expected);
         });
         if (momExt != null) {
            momExt.afterTime();
         }
      }
      resign(f);
      destroyFederationExecution(f);
      disconnect(f);
   }

   private void pair() throws Exception {
      Federate a = federate("A", "InteropA");
      Federate b = federate("B", "InteropB");
      connect(a);
      connect(b);
      createFederationExecution(a);
      join(a);
      join(b);
      handles(a);
      handles(b);
      steps.step("sameHandles", () -> {
         // Handles designate FOM elements for the whole federation execution: both must have the same.
         checkHandle(OBJECT_CLASS, need(a.objectClass, "object class handle"), b.objectClass);
         checkHandle(ATTRIBUTE_CUPS, need(a.attributeCups, "attribute handle"), b.attributeCups);
         checkHandle(ATTRIBUTE_FLAVOR, need(a.attributeFlavor, "attribute handle"), b.attributeFlavor);
         checkHandle(INTERACTION_CLASS, need(a.interactionClass, "interaction class handle"), b.interactionClass);
         checkHandle(PARAMETER_TEMPERATURE, need(a.parameterTemperature, "parameter handle"), b.parameterTemperature);
         checkHandle(PARAMETER_ACCURACY, need(a.parameterAccuracy, "parameter handle"), b.parameterAccuracy);
         checkHandle(PARAMETER_TIMELINESS, need(a.parameterTimeliness, "parameter handle"), b.parameterTimeliness);
         check(!Arrays.equals(Fmt.handleBytes(need(a.handle, "federate handle")),
               Fmt.handleBytes(need(b.handle, "federate handle"))), "both federates got the same federate handle");
      });
      publishObjectClass(a);
      publishInteractionClass(a);
      subscribeObjectClass(b);
      subscribeInteractionClass(b);

      int beforeRegister = b.callbacks.size();
      register(a);
      steps.step("B.discoverObjectInstance", () -> {
         needJoined(b);
         need(a.instance, "object instance handle");
         CallbackLog.Event event = await(b, beforeRegister, "discoverObjectInstance", e -> true);
         b.instance = (ObjectInstanceHandle) event.args[0];
         checkHandle("object instance", a.instance, event.args[0]);
         checkHandle("object class", need(b.objectClass, "object class handle"), event.args[1]);
         if (a.instanceName != null) {
            check(a.instanceName.equals(event.args[2]), "object instance name is " + Fmt.value(event.args[2])
                  + ", expected " + Fmt.quote(a.instanceName));
         }
         checkHandle("producing federate", a.handle, event.args[3]);
      });

      int beforeUpdate = b.callbacks.size();
      update(a);
      steps.step("B.reflectAttributeValues", () -> {
         needJoined(b);
         ObjectInstanceHandle instance = need(b.instance, "discovered object instance");
         // One update may be reflected in several parts (6.11): look for each attribute.
         checkReflected(b, beforeUpdate, instance, a, need(b.attributeCups, "attribute handle"), ATTRIBUTE_CUPS,
               cups);
         checkReflected(b, beforeUpdate, instance, a, need(b.attributeFlavor, "attribute handle"),
               ATTRIBUTE_FLAVOR, flavor);
      });

      int beforeSend = b.callbacks.size();
      send(a);
      steps.step("B.receiveInteraction", () -> {
         needJoined(b);
         InteractionClassHandle interactionClass = need(b.interactionClass, "interaction class handle");
         CallbackLog.Event event = await(b, beforeSend, "receiveInteraction",
               e -> e.args.length == 6 && interactionClass.equals(e.args[0]));
         checkParameters(b, event);
         checkBytes("user-supplied tag", TAG_INTERACTION, (byte[]) event.args[2]);
         checkHandle("producing federate", a.handle, event.args[4]);
      });

      if (options.mom) {
         mom(b, a);
      }
      MomExt momExt = options.momExt ? new MomExt(this, b, a) : null;
      if (momExt != null) {
         momExt.run();
      }
      if (options.objects) {
         new Objects(this, a, b).run();
      }
      if (options.ownership) {
         new Ownership(this, a, b).run();
      }
      if (options.ddm) {
         new Ddm(this, a, b).run();
      }
      if (options.sync) {
         new Sync(this, a, b).run();
      }
      if (options.save) {
         new SaveRestore(this, a, b).run();
         if (momExt != null) {
            momExt.afterSave();
         }
      }

      if (options.burst > 0) {
         new Burst(this, a, b).run();
      }

      if (options.time) {
         timestampedExchange(a, b);
         // B is now constrained and time granted. Allow the following receive-order removal (8.15).
         steps.step("B.enableAsynchronousDelivery", () -> {
            needJoined(b);
            b.rti.enableAsynchronousDelivery();
         });
         if (momExt != null) {
            momExt.afterTime();
         }
      }

      int beforeDelete = b.callbacks.size();
      steps.step("A.deleteObjectInstance", () -> {
         needJoined(a);
         a.rti.deleteObjectInstance(need(a.instance, "object instance handle"), TAG_DELETE);
      });
      steps.step("B.removeObjectInstance", () -> {
         needJoined(b);
         ObjectInstanceHandle instance = need(b.instance, "discovered object instance");
         CallbackLog.Event event = await(b, beforeDelete, "removeObjectInstance", e -> instance.equals(e.args[0]));
         checkBytes("user-supplied tag", TAG_DELETE, (byte[]) event.args[1]);
         checkHandle("producing federate", a.handle, event.args[2]);
      });

      evoke();
      resign(a);
      resign(b);
      destroyFederationExecution(a);
      disconnect(a);
      disconnect(b);
   }

   /** A regulates, B is constrained: an interaction A stamps must reach B in timestamp order (8.1). */
   private void timestampedExchange(Federate a, Federate b) {
      enableTimeRegulation(a);
      enableTimeConstrained(b);
      long[] stamp = {-1};
      int[] sent = {-1};
      steps.step("A.sendInteractionWithTime", () -> {
         needJoined(a);
         long time = need(a.now, "logical time") + LOOKAHEAD;
         int before = b.callbacks.size();
         MessageRetractionReturn retraction = a.rti.sendInteraction(
               need(a.interactionClass, "interaction class handle"), parameters(a), TAG_TIMED,
               need(a.time, "time factory").time(time));
         stamp[0] = time;
         sent[0] = before;
         Out.line("INFO A.sendInteractionWithTime time=" + time + " retractionHandleIsValid="
               + retraction.retractionHandleIsValid);
      });
      advance(a, 2 * LOOKAHEAD, "");

      int[] requested = {-1};
      steps.step("B.timeAdvanceRequest", () -> {
         needJoined(b);
         if (stamp[0] < 0) {
            throw new Steps.Skip("A.sendInteractionWithTime failed");
         }
         int before = b.callbacks.size();
         b.rti.timeAdvanceRequest(need(b.time, "time factory").time(stamp[0]));
         requested[0] = before;
      });
      CallbackLog.Event[] received = {null};
      steps.step("B.receiveInteractionWithTime", () -> {
         if (sent[0] < 0 || requested[0] < 0) {
            throw new Steps.Skip("the timestamped interaction was not sent or the advance not requested");
         }
         CallbackLog.Event event = await(b, sent[0], "receiveInteraction",
               e -> e.args.length == 10 && Arrays.equals(TAG_TIMED, (byte[]) e.args[2]));
         received[0] = event;
         checkParameters(b, event);
         checkHandle("producing federate", a.handle, event.args[4]);
         check(TimeKit.value(event.args[6]) == stamp[0], "timestamp is " + Fmt.value(event.args[6])
               + ", expected " + stamp[0]);
         check(event.args[7] == OrderType.TIMESTAMP, "sent order type is " + event.args[7]);
         check(event.args[8] == OrderType.TIMESTAMP, "received order type is " + event.args[8]);
      });
      steps.step("B.timeAdvanceGrant", () -> {
         if (requested[0] < 0) {
            throw new Steps.Skip("B.timeAdvanceRequest failed");
         }
         CallbackLog.Event grant = await(b, requested[0], "timeAdvanceGrant", e -> true);
         long granted = TimeKit.value(grant.args[0]);
         b.now = granted;
         check(granted == stamp[0], "granted time is " + granted + ", requested " + stamp[0]);
         if (received[0] != null) {
            check(b.callbacks.indexOf(received[0]) < b.callbacks.indexOf(grant),
                  "the timestamped interaction was delivered after the grant of its own time");
         }
      });
   }

   /**
    * Management object model (clause 11): {@code observer} discovers the HLAfederate object instances,
    * asks for their attribute values and asks the RTI which interaction classes {@code subject}
    * publishes. Every MOM value is decoded with the encoders of the client library, so the step fails
    * when the RTI and the client disagree on the encoding of a handle, a string or a handle list.
    */
   private void mom(Federate observer, Federate subject) {
      String prefix = observer.prefix + "mom.";
      ObjectClassHandle[] federateClass = {null};
      AttributeHandle[] attributes = new AttributeHandle[3];
      InteractionClassHandle[] request = {null};
      InteractionClassHandle[] report = {null};
      ParameterHandle[] parameters = new ParameterHandle[3];
      steps.step(prefix + "handles", () -> {
         needJoined(observer);
         federateClass[0] = observer.rti.getObjectClassHandle(MOM_FEDERATE_CLASS);
         handleInfo(observer, "mom.handles", MOM_FEDERATE_CLASS, federateClass[0]);
         String[] names = {MOM_FEDERATE_HANDLE, MOM_FEDERATE_NAME, MOM_FEDERATE_TYPE};
         for (int i = 0; i < names.length; i++) {
            attributes[i] = observer.rti.getAttributeHandle(federateClass[0], names[i]);
            handleInfo(observer, "mom.handles", names[i], attributes[i]);
         }
         request[0] = observer.rti.getInteractionClassHandle(MOM_REQUEST);
         handleInfo(observer, "mom.handles", MOM_REQUEST, request[0]);
         report[0] = observer.rti.getInteractionClassHandle(MOM_REPORT);
         handleInfo(observer, "mom.handles", MOM_REPORT, report[0]);
         parameters[0] = observer.rti.getParameterHandle(request[0], MOM_PARAMETER_FEDERATE);
         parameters[1] = observer.rti.getParameterHandle(report[0], MOM_PARAMETER_FEDERATE);
         parameters[2] = observer.rti.getParameterHandle(report[0], MOM_PARAMETER_CLASS_LIST);
         handleInfo(observer, "mom.handles", MOM_PARAMETER_FEDERATE, parameters[1]);
         handleInfo(observer, "mom.handles", MOM_PARAMETER_CLASS_LIST, parameters[2]);
         checkHandle(MOM_PARAMETER_FEDERATE + " of the report class", parameters[0], parameters[1]);
      });

      int[] subscribed = {-1};
      steps.step(prefix + "subscribeObjectClassAttributes", () -> {
         needJoined(observer);
         AttributeHandleSet set = observer.rti.getAttributeHandleSetFactory().create();
         for (AttributeHandle attribute : attributes) {
            set.add(need(attribute, "MOM attribute handle"));
         }
         int before = observer.callbacks.size();
         observer.rti.subscribeObjectClassAttributes(need(federateClass[0], "MOM object class handle"), set);
         subscribed[0] = before;
      });
      steps.step(prefix + "discoverObjectInstance", () -> {
         skipUnless(subscribed[0] >= 0, "the MOM subscription failed");
         // One HLAfederate object instance per joined federate (11.4.1).
         int expected = 0;
         for (Federate f : federates) {
            expected += f.joined ? 1 : 0;
         }
         List<Object> instances = new ArrayList<>();
         await(observer, subscribed[0], "discoverObjectInstance", e -> {
            if (federateClass[0].equals(e.args[1]) && !instances.contains(e.args[0])) {
               instances.add(e.args[0]);
            }
            return false;
         }, expected, instances);
         Out.line("INFO " + prefix + "discoverObjectInstance instances=" + Fmt.value(instances));
      });

      steps.step(prefix + "requestAttributeValueUpdate", () -> {
         needJoined(observer);
         skipUnless(subscribed[0] >= 0, "the MOM subscription failed");
         AttributeHandleSet set = observer.rti.getAttributeHandleSetFactory().create();
         for (AttributeHandle attribute : attributes) {
            set.add(attribute);
         }
         observer.rti.requestAttributeValueUpdate(federateClass[0], set, TAG_MOM_UPDATE);
      });
      steps.step(prefix + "reflectAttributeValues", () -> {
         needJoined(observer);
         skipUnless(subscribed[0] >= 0, "the MOM subscription failed");
         byte[] wanted = Fmt.handleBytes(need(subject.handle, "federate handle"));
         // The instance that describes the subject is the one whose HLAfederateHandle decodes to it.
         CallbackLog.Event first = await(observer, subscribed[0], "reflectAttributeValues", e -> {
            byte[] value = (byte[]) ((Map<?, ?>) e.args[1]).get(attributes[0]);
            return value != null && Arrays.equals(wanted, decodedFederate(observer, value));
         });
         Object instance = first.args[0];
         String name = decodedString(momValue(observer, subscribed[0], instance, attributes[1]));
         String type = decodedString(momValue(observer, subscribed[0], instance, attributes[2]));
         Out.line("INFO " + prefix + "reflectAttributeValues instance=" + Fmt.value(instance)
               + " " + MOM_FEDERATE_NAME + "=" + Fmt.quote(name) + " " + MOM_FEDERATE_TYPE + "=" + Fmt.quote(type));
         check(subject.name.equals(name), MOM_FEDERATE_NAME + " is " + Fmt.quote(name) + ", expected "
               + Fmt.quote(subject.name));
         check(FEDERATE_TYPE.equals(type), MOM_FEDERATE_TYPE + " is " + Fmt.quote(type) + ", expected "
               + Fmt.quote(FEDERATE_TYPE));
      });

      steps.step(prefix + "publishInteractionClass", () -> {
         needJoined(observer);
         observer.rti.publishInteractionClass(need(request[0], "MOM request class handle"));
      });
      steps.step(prefix + "subscribeInteractionClass", () -> {
         needJoined(observer);
         observer.rti.subscribeInteractionClass(need(report[0], "MOM report class handle"));
      });
      int[] asked = {-1};
      steps.step(prefix + "sendInteraction", () -> {
         needJoined(observer);
         need(report[0], "MOM report class handle");
         FederateHandle handle = observer.rti.getFederateHandleFactory().decode(
               Fmt.handleBytes(need(subject.handle, "federate handle")), 0);
         ParameterHandleValueMap values = observer.rti.getParameterHandleValueMapFactory().create(1);
         values.put(need(parameters[0], "MOM parameter handle"),
               encoders.createHLAfederateHandle(observer.rti, handle).toByteArray());
         int before = observer.callbacks.size();
         observer.rti.sendInteraction(need(request[0], "MOM request class handle"), values, TAG_MOM_REQUEST);
         asked[0] = before;
      });
      steps.step(prefix + "receiveInteraction", () -> {
         needJoined(observer);
         skipUnless(asked[0] >= 0, "the MOM request was not sent");
         CallbackLog.Event event = await(observer, asked[0], "receiveInteraction", e -> report[0].equals(e.args[0]));
         Map<?, ?> values = (Map<?, ?>) event.args[1];
         byte[] about = (byte[]) values.get(parameters[1]);
         check(about != null, "the report has no " + MOM_PARAMETER_FEDERATE + " parameter");
         checkBytes(MOM_PARAMETER_FEDERATE, Fmt.handleBytes(subject.handle), decodedFederate(observer, about));
         byte[] list = (byte[]) values.get(parameters[2]);
         check(list != null, "the report has no " + MOM_PARAMETER_CLASS_LIST + " parameter");
         // The subject publishes the scenario's interaction class; an observer that reports on itself
         // also publishes the request class it has just used.
         TreeSet<String> expected = new TreeSet<>();
         if (subject.interactionClass != null) {
            expected.add(Fmt.hex(Fmt.handleBytes(subject.interactionClass)));
         }
         if (subject == observer) {
            expected.add(Fmt.hex(Fmt.handleBytes(request[0])));
         }
         TreeSet<String> actual = decodedClassList(observer, list);
         Out.line("INFO " + prefix + "receiveInteraction " + MOM_PARAMETER_CLASS_LIST + "=" + actual);
         check(expected.equals(actual), MOM_PARAMETER_CLASS_LIST + " is " + actual + ", expected " + expected);
      });
   }

   /** The value of one attribute of a MOM object instance, from any reflection at or after {@code from}. */
   private byte[] momValue(Federate f, int from, Object instance, AttributeHandle attribute) throws Exception {
      CallbackLog.Event event = await(f, from, "reflectAttributeValues",
            e -> instance.equals(e.args[0]) && ((Map<?, ?>) e.args[1]).containsKey(attribute));
      return (byte[]) ((Map<?, ?>) event.args[1]).get(attribute);
   }

   /** The bytes of the federate handle in an encoded HLAfederateHandle value, or null when it is not one. */
   byte[] decodedFederate(Federate f, byte[] value) {
      try {
         return Fmt.handleBytes(encoders.createHLAfederateHandle(f.rti).decode(value).getValue());
      } catch (Exception e) {
         return null;
      }
   }

   String decodedString(byte[] value) throws Exception {
      HLAunicodeString text = encoders.createHLAunicodeString();
      text.decode(value);
      return text.getValue();
   }

   @SuppressWarnings("unchecked")
   private TreeSet<String> decodedClassList(Federate f, byte[] value) throws Exception {
      DataElementFactory<HLAinteractionClassHandle> element = i -> encoders.createHLAinteractionClassHandle(f.rti);
      HLAvariableArray<HLAinteractionClassHandle> list = encoders.createHLAvariableArray(element);
      list.decode(value);
      TreeSet<String> handles = new TreeSet<>();
      for (HLAinteractionClassHandle handle : list) {
         handles.add(Fmt.hex(Fmt.handleBytes(handle.getValue())));
      }
      return handles;
   }

   // ------------------------------------------------------------------------------------------------
   // Steps
   // ------------------------------------------------------------------------------------------------

   private Federate federate(String label, String name) throws Exception {
      Federate federate = new Federate(label, name, factory.getRtiAmbassador());
      federates.add(federate);
      return federate;
   }

   private void connect(Federate f) {
      steps.step(f.prefix + "connect", () -> {
         // The form of the RTI address and of the additional settings belongs to each client library
         // (1516.1 4.2 leaves both to the implementation).
         String address;
         StringBuilder settings;
         if (options.addressScheme) {
            // The transport is the scheme of the address; the settings are KEY=VALUE lines.
            address = options.scheme() + "://" + options.address;
            settings = new StringBuilder("FED_TIMEOUT_CONNECT=").append(options.connectTimeout);
            if (options.settings != null) {
               settings.append('\n').append(options.settings.replace(',', '\n'));
            }
         } else {
            address = options.address;
            settings = new StringBuilder("FedPro.connect.timeout=").append(options.connectTimeout);
            if (options.protocol != null) {
               settings.append(",FedPro.connect.protocol=").append(options.protocol);
            }
            if (options.settings != null) {
               settings.append(',').append(options.settings);
            }
         }
         RtiConfiguration configuration = RtiConfiguration.createConfiguration()
               .withRtiAddress(address)
               .withAdditionalSettings(settings.toString());
         CallbackModel model = options.immediate ? CallbackModel.HLA_IMMEDIATE : CallbackModel.HLA_EVOKED;
         f.sessionPossible = true;
         ConfigurationResult result;
         try {
            result = f.rti.connect(f.callbacks.ambassador(), model, configuration);
         } catch (ConnectionFailed e) {
            f.sessionPossible = false;
            throw e;
         }
         f.connected = true;
         Out.line("INFO " + f.prefix + "connect configurationUsed=" + result.configurationUsed
               + " addressUsed=" + result.addressUsed
               + " additionalSettingsResultCode=" + result.additionalSettingsResultCode
               + " message=" + Fmt.quote(result.message));
      });
   }

   private void listFederationExecutions(Federate f) {
      int[] called = {-1};
      steps.step(f.prefix + "listFederationExecutions", () -> {
         needConnected(f);
         int before = f.callbacks.size();
         f.rti.listFederationExecutions();
         called[0] = before;
      });
      steps.step(f.prefix + "reportFederationExecutions", () -> {
         if (called[0] < 0) {
            throw new Steps.Skip("listFederationExecutions failed");
         }
         await(f, called[0], "reportFederationExecutions", e -> true);
      });
   }

   private void createFederationExecution(Federate f) {
      steps.step(f.prefix + "createFederationExecution", () -> {
         needConnected(f);
         File module = new File(options.fomModule);
         Out.line("INFO " + f.prefix + "createFederationExecution federation=" + Fmt.quote(options.federation)
               + " fomModule=" + Fmt.quote(options.fomModule)
               + (module.isFile() ? " bytes=" + module.length() : " localFile=false")
               + " logicalTime=" + (options.logicalTime == null ? "unspecified" : Fmt.quote(options.logicalTime)));
         if (options.logicalTime == null) {
            f.rti.createFederationExecution(options.federation, options.fomModule);
         } else {
            f.rti.createFederationExecution(options.federation, options.fomModule, options.logicalTime);
         }
         creator = f;
      });
   }

   private void join(Federate f) {
      steps.step(f.prefix + "joinFederationExecution", () -> {
         needConnected(f);
         f.handle = f.rti.joinFederationExecution(f.name, FEDERATE_TYPE, options.federation);
         f.joined = true;
         String time;
         try {
            time = Fmt.quote(f.rti.getTimeFactory().getName());
         } catch (RTIexception | RuntimeException e) {
            time = "unavailable";
         }
         Out.line("INFO " + f.prefix + "joinFederationExecution federate=" + Fmt.value(f.handle)
               + " logicalTime=" + time);
      });
   }

   private void handles(Federate f) {
      steps.step(f.prefix + "getObjectClassHandle", () -> {
         needJoined(f);
         f.objectClass = f.rti.getObjectClassHandle(OBJECT_CLASS);
         handleInfo(f, "getObjectClassHandle", OBJECT_CLASS, f.objectClass);
      });
      steps.step(f.prefix + "getAttributeHandle", () -> {
         needJoined(f);
         ObjectClassHandle objectClass = need(f.objectClass, "object class handle");
         f.attributeCups = f.rti.getAttributeHandle(objectClass, ATTRIBUTE_CUPS);
         handleInfo(f, "getAttributeHandle", ATTRIBUTE_CUPS, f.attributeCups);
         f.attributeFlavor = f.rti.getAttributeHandle(objectClass, ATTRIBUTE_FLAVOR);
         handleInfo(f, "getAttributeHandle", ATTRIBUTE_FLAVOR, f.attributeFlavor);
      });
      steps.step(f.prefix + "getInteractionClassHandle", () -> {
         needJoined(f);
         f.interactionClass = f.rti.getInteractionClassHandle(INTERACTION_CLASS);
         handleInfo(f, "getInteractionClassHandle", INTERACTION_CLASS, f.interactionClass);
      });
      steps.step(f.prefix + "getParameterHandle", () -> {
         needJoined(f);
         InteractionClassHandle interactionClass = need(f.interactionClass, "interaction class handle");
         f.parameterTemperature = f.rti.getParameterHandle(interactionClass, PARAMETER_TEMPERATURE);
         handleInfo(f, "getParameterHandle", PARAMETER_TEMPERATURE, f.parameterTemperature);
         f.parameterAccuracy = f.rti.getParameterHandle(interactionClass, PARAMETER_ACCURACY);
         handleInfo(f, "getParameterHandle", PARAMETER_ACCURACY, f.parameterAccuracy);
         f.parameterTimeliness = f.rti.getParameterHandle(interactionClass, PARAMETER_TIMELINESS);
         handleInfo(f, "getParameterHandle", PARAMETER_TIMELINESS, f.parameterTimeliness);
      });
   }

   static void handleInfo(Federate f, String step, String name, Object handle) {
      Out.line("INFO " + f.prefix + step + " name=" + Fmt.quote(name) + " handle=" + Fmt.value(handle));
   }

   private void publishObjectClass(Federate f) {
      steps.step(f.prefix + "publishObjectClassAttributes", () -> {
         needJoined(f);
         f.rti.publishObjectClassAttributes(need(f.objectClass, "object class handle"), attributes(f));
      });
   }

   private void subscribeObjectClass(Federate f) {
      steps.step(f.prefix + "subscribeObjectClassAttributes", () -> {
         needJoined(f);
         f.rti.subscribeObjectClassAttributes(need(f.objectClass, "object class handle"), attributes(f));
      });
   }

   private void publishInteractionClass(Federate f) {
      steps.step(f.prefix + "publishInteractionClass", () -> {
         needJoined(f);
         f.rti.publishInteractionClass(need(f.interactionClass, "interaction class handle"));
      });
   }

   private void subscribeInteractionClass(Federate f) {
      steps.step(f.prefix + "subscribeInteractionClass", () -> {
         needJoined(f);
         f.rti.subscribeInteractionClass(need(f.interactionClass, "interaction class handle"));
      });
   }

   private void register(Federate f) {
      steps.step(f.prefix + "registerObjectInstance", () -> {
         needJoined(f);
         f.instance = f.rti.registerObjectInstance(need(f.objectClass, "object class handle"));
         Out.line("INFO " + f.prefix + "registerObjectInstance instance=" + Fmt.value(f.instance));
      });
      steps.step(f.prefix + "getObjectInstanceName", () -> {
         needJoined(f);
         f.instanceName = f.rti.getObjectInstanceName(need(f.instance, "object instance handle"));
         Out.line("INFO " + f.prefix + "getObjectInstanceName name=" + Fmt.quote(f.instanceName));
      });
   }

   private void update(Federate f) {
      steps.step(f.prefix + "updateAttributeValues", () -> {
         needJoined(f);
         AttributeHandleValueMap values = f.rti.getAttributeHandleValueMapFactory().create(2);
         values.put(need(f.attributeCups, "attribute handle"), cups);
         values.put(need(f.attributeFlavor, "attribute handle"), flavor);
         f.rti.updateAttributeValues(need(f.instance, "object instance handle"), values, TAG_UPDATE);
      });
   }

   private void send(Federate f) {
      steps.step(f.prefix + "sendInteraction", () -> {
         needJoined(f);
         f.rti.sendInteraction(need(f.interactionClass, "interaction class handle"), parameters(f),
               TAG_INTERACTION);
      });
   }

   private void synchronize(Federate f) {
      int[] registered = {-1};
      steps.step(f.prefix + "registerFederationSynchronizationPoint", () -> {
         needJoined(f);
         int before = f.callbacks.size();
         f.rti.registerFederationSynchronizationPoint(SYNCHRONIZATION_POINT, TAG_SYNC);
         registered[0] = before;
      });
      steps.step(f.prefix + "synchronizationPointRegistrationSucceeded", () -> {
         skipUnless(registered[0] >= 0, "registerFederationSynchronizationPoint failed");
         await(f, registered[0], "synchronizationPointRegistrationSucceeded",
               e -> SYNCHRONIZATION_POINT.equals(e.args[0]));
      });
      steps.step(f.prefix + "announceSynchronizationPoint", () -> {
         skipUnless(registered[0] >= 0, "registerFederationSynchronizationPoint failed");
         CallbackLog.Event event = await(f, registered[0], "announceSynchronizationPoint",
               e -> SYNCHRONIZATION_POINT.equals(e.args[0]));
         checkBytes("user-supplied tag", TAG_SYNC, (byte[]) event.args[1]);
      });
      int[] achieved = {-1};
      steps.step(f.prefix + "synchronizationPointAchieved", () -> {
         needJoined(f);
         skipUnless(registered[0] >= 0, "registerFederationSynchronizationPoint failed");
         int before = f.callbacks.size();
         f.rti.synchronizationPointAchieved(SYNCHRONIZATION_POINT);
         achieved[0] = before;
      });
      steps.step(f.prefix + "federationSynchronized", () -> {
         skipUnless(achieved[0] >= 0, "synchronizationPointAchieved failed");
         await(f, achieved[0], "federationSynchronized", e -> SYNCHRONIZATION_POINT.equals(e.args[0]));
      });
   }

   /** Evokes callbacks for a while; every callback is printed as it is delivered. */
   private void evoke() {
      steps.step("evokeCallbacks", options.evokeSeconds, () -> {
         boolean connected = false;
         for (Federate f : federates) {
            connected |= f.connected;
         }
         skipUnless(connected, "not connected");
         int before = callbackCount();
         long deadline = System.nanoTime() + (long) (options.evokeSeconds * 1e9);
         do {
            pump();
         } while (System.nanoTime() - deadline < 0);
         Out.line("INFO evokeCallbacks seconds=" + options.evokeSeconds + " callbacks="
               + (callbackCount() - before));
      });
   }

   private void enableTimeRegulation(Federate f) {
      int[] requested = {-1};
      steps.step(f.prefix + "enableTimeRegulation", () -> {
         needJoined(f);
         if (f.time == null) {
            f.time = new TimeKit(f.rti.getTimeFactory());
         }
         int before = f.callbacks.size();
         f.rti.enableTimeRegulation(f.time.interval(LOOKAHEAD));
         requested[0] = before;
      });
      steps.step(f.prefix + "timeRegulationEnabled", () -> {
         skipUnless(requested[0] >= 0, "enableTimeRegulation failed");
         CallbackLog.Event event = await(f, requested[0], "timeRegulationEnabled", e -> true);
         f.now = TimeKit.value(event.args[0]);
      });
   }

   private void enableTimeConstrained(Federate f) {
      int[] requested = {-1};
      steps.step(f.prefix + "enableTimeConstrained", () -> {
         needJoined(f);
         if (f.time == null) {
            f.time = new TimeKit(f.rti.getTimeFactory());
         }
         int before = f.callbacks.size();
         f.rti.enableTimeConstrained();
         requested[0] = before;
      });
      steps.step(f.prefix + "timeConstrainedEnabled", () -> {
         skipUnless(requested[0] >= 0, "enableTimeConstrained failed");
         CallbackLog.Event event = await(f, requested[0], "timeConstrainedEnabled", e -> true);
         f.now = TimeKit.value(event.args[0]);
      });
   }

   /** Time Advance Request by {@code delta}, then the matching Time Advance Grant. */
   private void advance(Federate f, long delta, String suffix) {
      int[] requested = {-1};
      long[] target = {0};
      steps.step(f.prefix + "timeAdvanceRequest" + suffix, () -> {
         needJoined(f);
         long time = need(f.now, "logical time") + delta;
         int before = f.callbacks.size();
         f.rti.timeAdvanceRequest(need(f.time, "time factory").time(time));
         target[0] = time;
         requested[0] = before;
      });
      steps.step(f.prefix + "timeAdvanceGrant" + suffix, () -> {
         skipUnless(requested[0] >= 0, "timeAdvanceRequest failed");
         CallbackLog.Event event = await(f, requested[0], "timeAdvanceGrant", e -> true);
         long granted = TimeKit.value(event.args[0]);
         f.now = granted;
         check(granted == target[0], "granted time is " + granted + ", requested " + target[0]);
      });
   }

   private void resign(Federate f) {
      steps.step(f.prefix + "resignFederationExecution", () -> {
         needJoined(f);
         f.rti.resignFederationExecution(ResignAction.DELETE_OBJECTS_THEN_DIVEST);
         f.joined = false;
      });
   }

   private void destroyFederationExecution(Federate f) {
      steps.step(f.prefix + "destroyFederationExecution", () -> {
         needConnected(f);
         skipUnless(creator != null, "the federation execution was not created");
         f.rti.destroyFederationExecution(options.federation);
         creator = null;
      });
   }

   private void disconnect(Federate f) {
      steps.step(f.prefix + "disconnect", () -> {
         needConnected(f);
         f.rti.disconnect();
         f.connected = false;
         f.sessionPossible = false;
      });
   }

   /** Leaves the RTI as clean as possible when the scenario did not reach its end. */
   private void cleanup() {
      for (Federate f : federates) {
         if (f.joined) {
            steps.cleanup(f.prefix + "resignFederationExecution", () -> {
               f.rti.resignFederationExecution(ResignAction.DELETE_OBJECTS_THEN_DIVEST);
               f.joined = false;
            });
         }
      }
      Federate owner = creator;
      if (owner != null && owner.connected) {
         steps.cleanup(owner.prefix + "destroyFederationExecution", () -> {
            owner.rti.destroyFederationExecution(options.federation);
            creator = null;
         });
      }
      for (Federate f : federates) {
         if (f.sessionPossible) {
            steps.cleanup(f.prefix + "disconnect", () -> {
               f.rti.disconnect();
               f.connected = false;
               f.sessionPossible = false;
            });
         }
      }
   }

   // ------------------------------------------------------------------------------------------------
   // Helpers
   // ------------------------------------------------------------------------------------------------

   AttributeHandleSet attributes(Federate f) throws RTIexception {
      AttributeHandleSet attributes = f.rti.getAttributeHandleSetFactory().create();
      attributes.add(need(f.attributeCups, "attribute handle"));
      attributes.add(need(f.attributeFlavor, "attribute handle"));
      return attributes;
   }

   ParameterHandleValueMap parameters(Federate f) throws RTIexception {
      ParameterHandleValueMap values = f.rti.getParameterHandleValueMapFactory().create(3);
      values.put(need(f.parameterTemperature, "parameter handle"), temperature);
      values.put(need(f.parameterAccuracy, "parameter handle"), accuracy);
      values.put(need(f.parameterTimeliness, "parameter handle"), timeliness);
      return values;
   }

   private int callbackCount() {
      int count = 0;
      for (Federate f : federates) {
         count += f.callbacks.size();
      }
      return count;
   }

   /**
    * Gives every connected federate the opportunity to receive callbacks. With the EVOKED model the
    * client library delivers callbacks, and answers them to the RTI, only inside Evoke Callback.
    */
   void pump() throws Exception {
      boolean evoked = false;
      if (!options.immediate) {
         for (Federate f : federates) {
            if (!f.connected) {
               continue;
            }
            evoked = true;
            try {
               while (f.rti.evokeCallback(0.02)) {
                  // more callbacks are waiting
               }
            } catch (CallNotAllowedFromWithinCallback e) {
               // The scenario never calls from inside a callback: see the note at the cleanup thread.
               String problem = ClientLog.lastProblem();
               throw new IllegalStateException(f.prefix + "evokeCallback: the client library could not deliver"
                     + " a callback" + (problem == null ? "" : " (" + problem + ")")
                     + " and now refuses every call from this thread");
            } catch (NullPointerException e) {
               throw new IllegalStateException(f.prefix + "evokeCallback: the client library has no session any"
                     + " more (connection lost)");
            }
         }
      }
      if (!evoked) {
         Thread.sleep(20);
      }
   }

   /** Evokes callbacks until federate {@code f} has received a matching one at or after {@code from}. */
   CallbackLog.Event await(Federate f, int from, String callback, Predicate<CallbackLog.Event> test)
         throws Exception {
      long deadline = System.nanoTime() + (long) (options.waitSeconds * 1e9);
      while (true) {
         CallbackLog.Event event = f.callbacks.find(from, callback, test);
         if (event != null) {
            return event;
         }
         if (System.nanoTime() - deadline > 0) {
            throw new TimeoutException("no matching " + callback + " callback within " + options.waitSeconds + " s");
         }
         pump();
      }
   }

   /**
    * Evokes callbacks until {@code collected}, which {@code test} fills as a side effect, holds
    * {@code expected} elements.
    */
   void await(Federate f, int from, String callback, Predicate<CallbackLog.Event> test, int expected,
         List<Object> collected) throws Exception {
      long deadline = System.nanoTime() + (long) (options.waitSeconds * 1e9);
      while (true) {
         f.callbacks.find(from, callback, test);
         if (collected.size() >= expected) {
            return;
         }
         if (System.nanoTime() - deadline > 0) {
            throw new TimeoutException(collected.size() + " matching " + callback + " callbacks within "
                  + options.waitSeconds + " s, expected " + expected);
         }
         pump();
      }
   }

   private void checkReflected(Federate f, int from, ObjectInstanceHandle instance, Federate producer,
         AttributeHandle attribute, String attributeName, byte[] expected) throws Exception {
      CallbackLog.Event event = await(f, from, "reflectAttributeValues", e -> e.args.length == 6
            && instance.equals(e.args[0]) && ((Map<?, ?>) e.args[1]).containsKey(attribute));
      checkBytes("attribute " + attributeName, expected, (byte[]) ((Map<?, ?>) event.args[1]).get(attribute));
      checkBytes("user-supplied tag", TAG_UPDATE, (byte[]) event.args[2]);
      checkHandle("producing federate", producer.handle, event.args[4]);
   }

   void checkParameters(Federate f, CallbackLog.Event event) throws Steps.CheckFailed {
      checkHandle("interaction class", need(f.interactionClass, "interaction class handle"), event.args[0]);
      Map<?, ?> values = (Map<?, ?>) event.args[1];
      check(values.size() == 3, "received " + values.size() + " parameters, expected 3");
      checkBytes("parameter " + PARAMETER_TEMPERATURE, temperature,
            (byte[]) values.get(need(f.parameterTemperature, "parameter handle")));
      checkBytes("parameter " + PARAMETER_ACCURACY, accuracy,
            (byte[]) values.get(need(f.parameterAccuracy, "parameter handle")));
      checkBytes("parameter " + PARAMETER_TIMELINESS, timeliness,
            (byte[]) values.get(need(f.parameterTimeliness, "parameter handle")));
   }

   static <T> T need(T value, String what) {
      if (value == null) {
         throw new Steps.Skip("no " + what + " (an earlier step failed)");
      }
      return value;
   }

   static void needConnected(Federate f) {
      skipUnless(f.connected, "not connected");
   }

   static void needJoined(Federate f) {
      skipUnless(f.joined, "not joined");
   }

   static void skipUnless(boolean condition, String reason) {
      if (!condition) {
         throw new Steps.Skip(reason);
      }
   }

   static void check(boolean condition, String message) throws Steps.CheckFailed {
      if (!condition) {
         throw new Steps.CheckFailed(message);
      }
   }

   static void checkBytes(String what, byte[] expected, byte[] actual) throws Steps.CheckFailed {
      check(Arrays.equals(expected, actual), what + " is " + Fmt.value(actual) + ", expected " + Fmt.value(expected));
   }

   /** Two handles are the same when their encoded forms are (12.13.3.3 c). */
   static void checkHandle(String what, Object expected, Object actual) throws Steps.CheckFailed {
      check(expected != null && actual != null
            && Arrays.equals(Fmt.handleBytes(expected), Fmt.handleBytes(actual)),
            what + " is " + Fmt.value(actual) + ", expected " + Fmt.value(expected));
   }
}
