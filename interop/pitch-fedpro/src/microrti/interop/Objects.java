package microrti.interop;

import hla.rti1516_2025.AttributeHandle;
import hla.rti1516_2025.AttributeHandleValueMap;
import hla.rti1516_2025.InteractionClassHandle;
import hla.rti1516_2025.InteractionClassHandleSet;
import hla.rti1516_2025.ObjectClassHandle;
import hla.rti1516_2025.ObjectInstanceHandle;
import hla.rti1516_2025.ParameterHandleValueMap;
import hla.rti1516_2025.TransportationTypeHandle;
import hla.rti1516_2025.exceptions.FederateOwnsAttributes;
import hla.rti1516_2025.exceptions.IllegalName;
import hla.rti1516_2025.exceptions.ObjectInstanceNameInUse;
import hla.rti1516_2025.exceptions.ObjectInstanceNameNotReserved;
import hla.rti1516_2025.exceptions.ObjectInstanceNotKnown;

import java.util.Arrays;
import java.util.Collection;
import java.util.HashSet;
import java.util.Map;
import java.util.Set;
import java.util.TreeSet;

/**
 * What the base scenario leaves out of declaration and object management (clauses 5 and 6): the
 * relevance and scope advisories, object instance name reservation, Request Attribute Value Update and
 * the Auto-Provide Switch, transportation type changes, directed interactions and Local Delete Object
 * Instance. A owns and sends, B subscribes, on classes no other group uses.
 */
final class Objects extends Group {
   static final String OBJECT_CLASS = "HLAobjectRoot.Employee.Cashier";
   static final String DIRECTED_CLASS = "HLAobjectRoot.Employee.Server";
   static final String DIRECTED_INTERACTION = "HLAinteractionRoot.ServerAction.TakeOrder";
   static final String INTERACTION_CLASS = "HLAinteractionRoot.CustomerTransactions.OrderTaken.FromKidsMenu";
   static final String NAME = "InteropCashier";

   private static final class Side {
      final Federate f;
      ObjectClassHandle objectClass;
      AttributeHandle name;
      AttributeHandle pay;
      InteractionClassHandle interaction;
      ObjectInstanceHandle instance;
      TransportationTypeHandle reliable;
      TransportationTypeHandle bestEffort;

      Side(Federate f) {
         this.f = f;
      }
   }

   private final Side a;
   private final Side b;
   private final byte[] nameValue;
   private final byte[] payValue;
   private boolean subscribed;

   Objects(Scenario scenario, Federate a, Federate b) {
      super(scenario, "obj");
      this.a = new Side(a);
      this.b = new Side(b);
      nameValue = encoders.createHLAunicodeString("Ada").toByteArray();
      payValue = encoders.createHLAfloat32BE(21.5f).toByteArray();
   }

   void run() {
      handles();
      registrationAdvisory();
      names();
      register();
      requestUpdate();
      attributeTransportation();
      interactions();
      directed();
      localDelete();
      end();
   }

   private void handles() {
      for (Side side : new Side[] {a, b}) {
         step(side.f, "handles", () -> {
            side.objectClass = side.f.rti.getObjectClassHandle(OBJECT_CLASS);
            side.name = side.f.rti.getAttributeHandle(side.objectClass, "Name");
            side.pay = side.f.rti.getAttributeHandle(side.objectClass, "PayRate");
            side.interaction = side.f.rti.getInteractionClassHandle(INTERACTION_CLASS);
            side.reliable = side.f.rti.getTransportationTypeHandle("HLAreliable");
            side.bestEffort = side.f.rti.getTransportationTypeHandle("HLAbestEffort");
            check("HLAbestEffort".equals(side.f.rti.getTransportationTypeName(side.bestEffort)),
                  "the name of the best-effort transportation type is "
                        + side.f.rti.getTransportationTypeName(side.bestEffort));
            check(OBJECT_CLASS.equals(side.f.rti.getObjectClassName(side.objectClass)), "the object class name is "
                  + side.f.rti.getObjectClassName(side.objectClass));
            check("PayRate".equals(side.f.rti.getAttributeName(side.objectClass, side.pay)), "the attribute name is "
                  + side.f.rti.getAttributeName(side.objectClass, side.pay));
            check(INTERACTION_CLASS.equals(side.f.rti.getInteractionClassName(side.interaction)),
                  "the interaction class name is " + side.f.rti.getInteractionClassName(side.interaction));
         });
      }
   }

   /** 5.10: Start Registration For Object Class when the first subscriber appears, not before. */
   private void registrationAdvisory() {
      step(a.f, "startRegistrationForObjectClass", () -> {
         check(a.f.rti.getObjectClassRelevanceAdvisorySwitch(), "the Object Class Relevance Advisory Switch is"
               + " disabled although the FOM module enables it");
         int before = a.f.callbacks.size();
         a.f.rti.publishObjectClassAttributes(need(a.objectClass, "object class handle"), set(a.f, a.name, a.pay));
         flush(a.f);
         absent(a.f, before, "startRegistrationForObjectClass", e -> same(e.args[0], a.objectClass),
               "nobody subscribes to the class yet");
         // The scope advisories of B are wanted from the first discovery on.
         b.f.rti.setAttributeScopeAdvisorySwitch(true);
         b.f.rti.subscribeObjectClassAttributes(need(b.objectClass, "object class handle"), set(b.f, b.name, b.pay));
         subscribed = true;
         await(a.f, before, "startRegistrationForObjectClass", e -> same(e.args[0], a.objectClass));
      });
   }

   /** 6.2 to 6.7: object instance name reservation. */
   private void names() {
      step(a.f, "objectInstanceNameReservationSucceeded", () -> {
         int before = a.f.callbacks.size();
         a.f.rti.reserveObjectInstanceName(NAME);
         await(a.f, before, "objectInstanceNameReservationSucceeded", e -> NAME.equals(e.args[0]));
         try {
            a.f.rti.reserveObjectInstanceName("HLAinteropCashier");
            throw new Steps.CheckFailed("a name that begins with HLA was accepted");
         } catch (IllegalName e) {
            // expected (6.2)
         }
      });
      step(b.f, "objectInstanceNameReservationFailed", () -> {
         int before = b.f.callbacks.size();
         b.f.rti.reserveObjectInstanceName(NAME);
         await(b.f, before, "objectInstanceNameReservationFailed", e -> NAME.equals(e.args[0]));
      });
      step(a.f, "multipleObjectInstanceNameReservationSucceeded", () -> {
         int before = a.f.callbacks.size();
         Set<String> names = new HashSet<>(Arrays.asList(NAME + "2", NAME + "3"));
         a.f.rti.reserveMultipleObjectInstanceNames(names);
         CallbackLog.Event event = await(a.f, before, "multipleObjectInstanceNameReservationSucceeded", e -> true);
         check(names.equals(event.args[0]), "the reserved names are " + Fmt.value(event.args[0]));
      });
      step(b.f, "multipleObjectInstanceNameReservationFailed", () -> {
         int before = b.f.callbacks.size();
         Set<String> names = new HashSet<>(Arrays.asList(NAME + "3", NAME + "4"));
         b.f.rti.reserveMultipleObjectInstanceNames(names);
         CallbackLog.Event event = await(b.f, before, "multipleObjectInstanceNameReservationFailed", e -> true);
         check(names.equals(event.args[0]), "the refused names are " + Fmt.value(event.args[0]));
         // One name was taken: none of the set is reserved (6.5), so the free one can still be had.
         int again = b.f.callbacks.size();
         b.f.rti.reserveObjectInstanceName(NAME + "4");
         await(b.f, again, "objectInstanceNameReservationSucceeded", e -> (NAME + "4").equals(e.args[0]));
         // A reservation belongs to the federate that made it (6.8).
         try {
            a.f.rti.registerObjectInstance(a.objectClass, NAME + "4");
            throw new Steps.CheckFailed("an object instance was registered under a name reserved by another federate");
         } catch (ObjectInstanceNameNotReserved e) {
            // expected
         }
      });
      step(b.f, "releaseObjectInstanceName", () -> {
         a.f.rti.releaseObjectInstanceName(NAME + "2");
         Set<String> names = new HashSet<>(Arrays.asList(NAME + "3"));
         a.f.rti.releaseMultipleObjectInstanceNames(names);
         int before = b.f.callbacks.size();
         b.f.rti.reserveMultipleObjectInstanceNames(new HashSet<>(Arrays.asList(NAME + "2", NAME + "3")));
         await(b.f, before, "multipleObjectInstanceNameReservationSucceeded", e -> true);
         b.f.rti.releaseMultipleObjectInstanceNames(new HashSet<>(Arrays.asList(NAME + "2", NAME + "3")));
         b.f.rti.releaseObjectInstanceName(NAME + "4");
      });
   }

   private void register() {
      int[] markA = {-1};
      int[] markB = {-1};
      step(a.f, "registerObjectInstance", () -> {
         Scenario.skipUnless(subscribed, "the subscription failed");
         int beforeA = a.f.callbacks.size();
         int beforeB = b.f.callbacks.size();
         a.instance = a.f.rti.registerObjectInstance(a.objectClass, NAME);
         markA[0] = beforeA;
         markB[0] = beforeB;
         check(NAME.equals(a.f.rti.getObjectInstanceName(a.instance)), "the instance has the name "
               + a.f.rti.getObjectInstanceName(a.instance));
         try {
            a.f.rti.registerObjectInstance(a.objectClass, NAME);
            throw new Steps.CheckFailed("two object instances have the same name");
         } catch (ObjectInstanceNameInUse e) {
            // expected (6.8)
         }
      });
      step(b.f, "discoverObjectInstance", () -> {
         CallbackLog.Event event = await(b.f, need(markB[0], "the registration"), "discoverObjectInstance",
               e -> same(e.args[0], a.instance));
         b.instance = (ObjectInstanceHandle) event.args[0];
         check(NAME.equals(event.args[2]), "discovered under the name " + Fmt.value(event.args[2]));
         check(same(event.args[1], b.objectClass), "discovered as " + Fmt.value(event.args[1]));
         check(same(b.f.rti.getObjectInstanceHandle(NAME), b.instance), "the name designates another instance");
         check(same(b.f.rti.getKnownObjectClassHandle(b.instance), b.objectClass), "the known class is "
               + Fmt.value(b.f.rti.getKnownObjectClassHandle(b.instance)));
      });
      step(b.f, "attributesInScope", () -> {
         // 6.19: the subscribed attributes owned by A, once the instance is known.
         int from = need(markB[0], "the registration");
         TreeSet<String> seen = scope(b, from, "attributesInScope", hex(b.name, b.pay));
         check(seen.equals(hex(b.name, b.pay)), "attributes in scope are " + seen);
         CallbackLog.Event discovery = b.f.callbacks.find(from, "discoverObjectInstance",
               e -> same(e.args[0], b.instance));
         CallbackLog.Event scope = b.f.callbacks.find(from, "attributesInScope", e -> same(e.args[0], b.instance));
         check(b.f.callbacks.indexOf(discovery) < b.f.callbacks.indexOf(scope), "attributes in scope before the"
               + " discovery of the instance");
      });
      step(a.f, "turnUpdatesOnForObjectInstance", () -> {
         // 6.23: somebody subscribes to the attributes A owns (the Attribute Relevance Advisory Switch is on).
         check(a.f.rti.getAttributeRelevanceAdvisorySwitch(), "the Attribute Relevance Advisory Switch is disabled"
               + " although the FOM module enables it");
         TreeSet<String> seen = new TreeSet<>();
         await(a.f, need(markA[0], "the registration"), "turnUpdatesOnForObjectInstance", e -> {
            if (same(e.args[0], a.instance)) {
               seen.addAll(hex((Collection<?>) e.args[1]));
            }
            return seen.containsAll(hex(a.name, a.pay));
         });
         check(seen.equals(hex(a.name, a.pay)), "updates were turned on for " + seen);
      });
      step(a.f, "provideAttributeValueUpdate-autoProvide", () -> {
         // 6.1.9: the Auto-Provide Switch is enabled by the FOM module; the attributes came in scope at B.
         check(a.f.rti.getAutoProvideSwitch(), "the Auto-Provide Switch is disabled although the FOM module"
               + " enables it");
         TreeSet<String> seen = new TreeSet<>();
         await(a.f, need(markA[0], "the registration"), "provideAttributeValueUpdate", e -> {
            if (same(e.args[0], a.instance)) {
               seen.addAll(hex((Collection<?>) e.args[1]));
            }
            return seen.containsAll(hex(a.name, a.pay));
         });
         check(seen.equals(hex(a.name, a.pay)), "values were solicited for " + seen);
      });
   }

   /** 6.21, 6.22: by instance and by class; the owner answers with an update. */
   private void requestUpdate() {
      byte[] tag = tag("obj-request");
      int[] mark = {-1};
      step(b.f, "requestAttributeValueUpdate", () -> {
         int before = a.f.callbacks.size();
         b.f.rti.requestAttributeValueUpdate(need(b.instance, "object instance"), set(b.f, b.pay), tag);
         mark[0] = before;
      });
      step(a.f, "provideAttributeValueUpdate", () -> {
         CallbackLog.Event event = await(a.f, need(mark[0], "the request"), "provideAttributeValueUpdate",
               e -> same(e.args[0], a.instance));
         checkSet("the requested attribute set", event.args[1], a.pay);
         Scenario.checkBytes("user-supplied tag", tag, (byte[]) event.args[2]);
      });
      step(b.f, "reflectAttributeValues", () -> {
         need(mark[0], "the request");
         int before = b.f.callbacks.size();
         update("obj-provided", a.name, a.pay);
         CallbackLog.Event event = await(b.f, before, "reflectAttributeValues",
               e -> Arrays.equals(tag("obj-provided"), (byte[]) e.args[2]));
         check(same(event.args[0], b.instance), "reflected on " + Fmt.value(event.args[0]));
         Scenario.checkBytes("attribute Name", nameValue, valueOf(event.args[1], b.name));
         Scenario.checkBytes("attribute PayRate", payValue, valueOf(event.args[1], b.pay));
         check(same(event.args[3], b.reliable), "transportation type is " + Fmt.value(event.args[3]));
      });
      step(a.f, "provideAttributeValueUpdate-byClass", () -> {
         need(mark[0], "the request");
         byte[] classTag = tag("obj-request-class");
         int before = a.f.callbacks.size();
         b.f.rti.requestAttributeValueUpdate(b.objectClass, set(b.f, b.name), classTag);
         CallbackLog.Event event = await(a.f, before, "provideAttributeValueUpdate",
               e -> Arrays.equals(classTag, (byte[]) e.args[2]));
         check(same(event.args[0], a.instance), "values are asked for " + Fmt.value(event.args[0]));
         checkSet("the requested attribute set", event.args[1], a.name);
      });
   }

   /** 6.25 to 6.29: one attribute goes best effort; an update of both attributes arrives in two parts. */
   private void attributeTransportation() {
      boolean[] changed = {false};
      step(a.f, "confirmAttributeTransportationTypeChange", () -> {
         int before = a.f.callbacks.size();
         a.f.rti.requestAttributeTransportationTypeChange(need(a.instance, "object instance"), set(a.f, a.pay),
               a.bestEffort);
         CallbackLog.Event event = await(a.f, before, "confirmAttributeTransportationTypeChange",
               e -> same(e.args[0], a.instance));
         checkSet("the confirmed attribute set", event.args[1], a.pay);
         check(same(event.args[2], a.bestEffort), "the achieved transportation type is " + Fmt.value(event.args[2]));
         changed[0] = true;
      });
      for (Side side : new Side[] {a, b}) {
         step(side.f, "reportAttributeTransportationType", () -> {
            Scenario.skipUnless(changed[0], "the transportation type was not changed");
            int before = side.f.callbacks.size();
            side.f.rti.queryAttributeTransportationType(need(side.instance, "object instance"), side.pay);
            side.f.rti.queryAttributeTransportationType(side.instance, side.name);
            CallbackLog.Event pay = await(side.f, before, "reportAttributeTransportationType",
                  e -> same(e.args[0], side.instance) && same(e.args[1], side.pay));
            check(same(pay.args[2], side.bestEffort), "PayRate is reported as " + Fmt.value(pay.args[2]));
            CallbackLog.Event name = await(side.f, before, "reportAttributeTransportationType",
                  e -> same(e.args[0], side.instance) && same(e.args[1], side.name));
            check(same(name.args[2], side.reliable), "Name is reported as " + Fmt.value(name.args[2]));
         });
      }
      step(b.f, "reflectAttributeValues-bestEffort", () -> {
         Scenario.skipUnless(changed[0], "the transportation type was not changed");
         int before = b.f.callbacks.size();
         update("obj-two-transports", a.name, a.pay);
         // 6.11: one Reflect Attribute Values per transportation type.
         CallbackLog.Event pay = await(b.f, before, "reflectAttributeValues",
               e -> same(e.args[0], b.instance) && valueOf(e.args[1], b.pay) != null);
         CallbackLog.Event name = await(b.f, before, "reflectAttributeValues",
               e -> same(e.args[0], b.instance) && valueOf(e.args[1], b.name) != null);
         check(same(pay.args[3], b.bestEffort), "PayRate arrived with " + Fmt.value(pay.args[3]));
         check(same(name.args[3], b.reliable), "Name arrived with " + Fmt.value(name.args[3]));
         check(pay != name, "attributes of two transportation types arrived in one reflection");
         Scenario.checkBytes("user-supplied tag", tag("obj-two-transports"), (byte[]) pay.args[2]);
         Scenario.checkBytes("user-supplied tag", tag("obj-two-transports"), (byte[]) name.args[2]);
      });
   }

   /** 5.12, 5.13, 6.30 to 6.33: interaction relevance advisories and the transportation type of a class. */
   private void interactions() {
      boolean[] published = {false};
      step(a.f, "turnInteractionsOn", () -> {
         check(a.f.rti.getInteractionRelevanceAdvisorySwitch(), "the Interaction Relevance Advisory Switch is"
               + " disabled although the FOM module enables it");
         int before = a.f.callbacks.size();
         a.f.rti.publishInteractionClass(need(a.interaction, "interaction class handle"));
         published[0] = true;
         flush(a.f);
         absent(a.f, before, "turnInteractionsOn", e -> same(e.args[0], a.interaction),
               "nobody subscribes to the class yet");
         b.f.rti.subscribeInteractionClass(need(b.interaction, "interaction class handle"));
         await(a.f, before, "turnInteractionsOn", e -> same(e.args[0], a.interaction));
      });
      step(a.f, "confirmInteractionTransportationTypeChange", () -> {
         Scenario.skipUnless(published[0], "the interaction class is not published");
         int before = a.f.callbacks.size();
         a.f.rti.requestInteractionTransportationTypeChange(a.interaction, a.bestEffort);
         CallbackLog.Event event = await(a.f, before, "confirmInteractionTransportationTypeChange",
               e -> same(e.args[0], a.interaction));
         check(same(event.args[1], a.bestEffort), "the achieved transportation type is " + Fmt.value(event.args[1]));
      });
      step(b.f, "reportInteractionTransportationType", () -> {
         Scenario.skipUnless(published[0], "the interaction class is not published");
         // 6.32: any federate may ask about the transportation type another federate sends a class with.
         int before = b.f.callbacks.size();
         b.f.rti.queryInteractionTransportationType(b.f.rti.getFederateHandle(a.f.name), b.interaction);
         CallbackLog.Event event = await(b.f, before, "reportInteractionTransportationType",
               e -> same(e.args[1], b.interaction));
         check(same(event.args[0], a.f.handle), "the report is about " + Fmt.value(event.args[0]));
         check(same(event.args[2], b.bestEffort), "the reported transportation type is " + Fmt.value(event.args[2]));
      });
      step(b.f, "receiveInteraction-bestEffort", () -> {
         Scenario.skipUnless(published[0], "the interaction class is not published");
         int before = b.f.callbacks.size();
         ParameterHandleValueMap none = a.f.rti.getParameterHandleValueMapFactory().create(0);
         a.f.rti.sendInteraction(a.interaction, none, tag("obj-best-effort"));
         CallbackLog.Event event = await(b.f, before, "receiveInteraction", e -> same(e.args[0], b.interaction));
         Scenario.checkBytes("user-supplied tag", tag("obj-best-effort"), (byte[]) event.args[2]);
         check(same(event.args[3], b.bestEffort), "transportation type is " + Fmt.value(event.args[3]));
         check(((Map<?, ?>) event.args[1]).isEmpty(), "parameters arrived although none was sent");
      });
      step(a.f, "turnInteractionsOff", () -> {
         Scenario.skipUnless(published[0], "the interaction class is not published");
         int before = a.f.callbacks.size();
         b.f.rti.unsubscribeInteractionClass(b.interaction);
         await(a.f, before, "turnInteractionsOff", e -> same(e.args[0], a.interaction));
         a.f.rti.unpublishInteractionClass(a.interaction);
      });
   }

   /**
    * 5.6 to 5.9, 6.14, 6.15: B sends a directed interaction to an instance of A; A is subscribed by
    * ownership, then universally.
    */
   private void directed() {
      Object[] mine = new Object[4];
      Object[] theirs = new Object[4];
      step(a.f, "subscribeObjectClassDirectedInteractions", () -> {
         for (Object[] side : new Object[][] {mine, theirs}) {
            Federate f = side == mine ? a.f : b.f;
            side[0] = f.rti.getObjectClassHandle(DIRECTED_CLASS);
            side[1] = f.rti.getAttributeHandle((ObjectClassHandle) side[0], "State");
            side[2] = f.rti.getInteractionClassHandle(DIRECTED_INTERACTION);
            InteractionClassHandleSet interactions = f.rti.getInteractionClassHandleSetFactory().create();
            interactions.add((InteractionClassHandle) side[2]);
            // Each federate owns one instance, knows the other and may send to it.
            f.rti.publishObjectClassAttributes((ObjectClassHandle) side[0], set(f, (AttributeHandle) side[1]));
            f.rti.subscribeObjectClassAttributes((ObjectClassHandle) side[0], set(f, (AttributeHandle) side[1]));
            f.rti.publishObjectClassDirectedInteractions((ObjectClassHandle) side[0], interactions);
            if (f == a.f) {
               f.rti.subscribeObjectClassDirectedInteractions((ObjectClassHandle) side[0], interactions);
            }
         }
         int beforeA = a.f.callbacks.size();
         int beforeB = b.f.callbacks.size();
         mine[3] = a.f.rti.registerObjectInstance((ObjectClassHandle) mine[0]);
         theirs[3] = b.f.rti.registerObjectInstance((ObjectClassHandle) theirs[0]);
         await(b.f, beforeB, "discoverObjectInstance", e -> same(e.args[0], mine[3]));
         await(a.f, beforeA, "discoverObjectInstance", e -> same(e.args[0], theirs[3]));
      });
      step(a.f, "receiveDirectedInteraction", () -> {
         need(theirs[3], "object instance");
         int before = a.f.callbacks.size();
         ParameterHandleValueMap none = b.f.rti.getParameterHandleValueMapFactory().create(0);
         // To B's own instance: A owns nothing of it and is subscribed by ownership (5.8).
         b.f.rti.sendDirectedInteraction((InteractionClassHandle) theirs[2], (ObjectInstanceHandle) theirs[3], none,
               tag("obj-directed-not-owned"));
         b.f.rti.sendDirectedInteraction((InteractionClassHandle) theirs[2], (ObjectInstanceHandle) mine[3], none,
               tag("obj-directed"));
         CallbackLog.Event event = await(a.f, before, "receiveDirectedInteraction",
               e -> Arrays.equals(tag("obj-directed"), (byte[]) e.args[3]));
         check(same(event.args[0], mine[2]), "interaction class is " + Fmt.value(event.args[0]));
         check(same(event.args[1], mine[3]), "object instance is " + Fmt.value(event.args[1]));
         check(((Map<?, ?>) event.args[2]).isEmpty(), "parameters arrived although none was sent");
         check(same(event.args[4], a.reliable), "transportation type is " + Fmt.value(event.args[4]));
         check(same(event.args[5], b.f.handle), "producing federate is " + Fmt.value(event.args[5]));
         absent(a.f, before, "receiveDirectedInteraction",
               e -> Arrays.equals(tag("obj-directed-not-owned"), (byte[]) e.args[3]),
               "A owns no attribute of the target instance and is subscribed by ownership");
         // 6.14: the sender never receives its own directed interaction.
         flush(b.f);
         absent(b.f, 0, "receiveDirectedInteraction", e -> true, "B is not subscribed");
      });
      step(a.f, "receiveDirectedInteraction-universal", () -> {
         need(theirs[3], "object instance");
         InteractionClassHandleSet interactions = a.f.rti.getInteractionClassHandleSetFactory().create();
         interactions.add((InteractionClassHandle) mine[2]);
         a.f.rti.subscribeObjectClassDirectedInteractionsUniversally((ObjectClassHandle) mine[0], interactions);
         int before = a.f.callbacks.size();
         ParameterHandleValueMap none = b.f.rti.getParameterHandleValueMapFactory().create(0);
         b.f.rti.sendDirectedInteraction((InteractionClassHandle) theirs[2], (ObjectInstanceHandle) theirs[3], none,
               tag("obj-directed-universal"));
         CallbackLog.Event event = await(a.f, before, "receiveDirectedInteraction",
               e -> Arrays.equals(tag("obj-directed-universal"), (byte[]) e.args[3]));
         check(same(event.args[1], theirs[3]), "object instance is " + Fmt.value(event.args[1]));
         check(same(event.args[5], b.f.handle), "producing federate is " + Fmt.value(event.args[5]));
      });
      step(a.f, "unsubscribeObjectClassDirectedInteractions", () -> {
         need(theirs[3], "object instance");
         a.f.rti.unsubscribeObjectClassDirectedInteractions((ObjectClassHandle) mine[0]);
         int before = a.f.callbacks.size();
         ParameterHandleValueMap none = b.f.rti.getParameterHandleValueMapFactory().create(0);
         b.f.rti.sendDirectedInteraction((InteractionClassHandle) theirs[2], (ObjectInstanceHandle) mine[3], none,
               tag("obj-directed-unsubscribed"));
         flush(a.f);
         absent(a.f, before, "receiveDirectedInteraction", e -> true, "A is no longer subscribed");
         // Leave the class as the other groups expect it: nothing published, nothing subscribed.
         a.f.rti.deleteObjectInstance((ObjectInstanceHandle) mine[3], tag("obj-directed-end"));
         b.f.rti.deleteObjectInstance((ObjectInstanceHandle) theirs[3], tag("obj-directed-end"));
         for (Object[] side : new Object[][] {mine, theirs}) {
            Federate f = side == mine ? a.f : b.f;
            f.rti.unpublishObjectClassDirectedInteractions((ObjectClassHandle) side[0]);
            f.rti.unsubscribeObjectClass((ObjectClassHandle) side[0]);
            f.rti.unpublishObjectClass((ObjectClassHandle) side[0]);
         }
      });
   }

   /**
    * 6.18: B forgets the instance. B is still subscribed and A still owns the attributes, so B is told of
    * the instance again (at once or with the next update: both readings of 6.18 are accepted).
    */
   private void localDelete() {
      step(b.f, "localDeleteObjectInstance", () -> {
         need(b.instance, "object instance");
         try {
            a.f.rti.localDeleteObjectInstance(a.instance);
            throw new Steps.CheckFailed("the owner of attributes of an instance deleted it locally");
         } catch (FederateOwnsAttributes e) {
            // expected
         }
         int before = b.f.callbacks.size();
         b.f.rti.localDeleteObjectInstance(b.instance);
         // The instance still exists for its owner.
         check(NAME.equals(a.f.rti.getObjectInstanceName(a.instance)), "the instance lost its name");
         flush(b.f);
         absent(b.f, before, "removeObjectInstance", e -> same(e.args[0], b.instance),
               "a local delete removes nothing");
      });
      step(b.f, "discoverObjectInstance-again", () -> {
         need(b.instance, "object instance");
         int before = b.f.callbacks.size();
         update("obj-after-local-delete", a.name);
         CallbackLog.Event event = await(b.f, before, "reflectAttributeValues",
               e -> Arrays.equals(tag("obj-after-local-delete"), (byte[]) e.args[2]));
         check(same(event.args[0], b.instance), "reflected on " + Fmt.value(event.args[0]));
         // The federate was told to forget the instance: it must be told of it again before any reflection.
         int from = 0;
         CallbackLog.Event first = b.f.callbacks.find(from, "discoverObjectInstance", e -> same(e.args[0], b.instance));
         CallbackLog.Event again = b.f.callbacks.find(b.f.callbacks.indexOf(first) + 1, "discoverObjectInstance",
               e -> same(e.args[0], b.instance));
         check(again != null, "the instance was reflected after Local Delete Object Instance without a new discovery");
         check(b.f.callbacks.indexOf(again) < b.f.callbacks.indexOf(event), "reflected before the new discovery");
         check(NAME.equals(again.args[2]), "discovered again under the name " + Fmt.value(again.args[2]));
      });
   }

   /** 6.19, 6.20, 6.24, 5.7, 5.11: scope follows ownership; what a subscriber that leaves causes. */
   private void end() {
      step(b.f, "attributesOutOfScope", () -> {
         need(b.instance, "object instance");
         // 6.1.2 b): an instance attribute that nobody owns is not in scope.
         int before = b.f.callbacks.size();
         a.f.rti.unconditionalAttributeOwnershipDivestiture(a.instance, set(a.f, a.pay), tag("obj-divest"));
         TreeSet<String> seen = scope(b, before, "attributesOutOfScope", hex(b.pay));
         check(seen.equals(hex(b.pay)), "attributes out of scope are " + seen);
         int again = b.f.callbacks.size();
         int mine = a.f.callbacks.size();
         a.f.rti.attributeOwnershipAcquisitionIfAvailable(a.instance, set(a.f, a.pay), tag("obj-reacquire"));
         await(a.f, mine, "attributeOwnershipAcquisitionNotification", e -> same(e.args[0], a.instance));
         seen = scope(b, again, "attributesInScope", hex(b.pay));
         check(seen.equals(hex(b.pay)), "attributes back in scope are " + seen);
      });
      step(b.f, "unsubscribeObjectClassAttributes", () -> {
         need(b.instance, "object instance");
         int beforeA = a.f.callbacks.size();
         int beforeB = b.f.callbacks.size();
         b.f.rti.unsubscribeObjectClassAttributes(b.objectClass, set(b.f, b.pay));
         CallbackLog.Event off = await(a.f, beforeA, "turnUpdatesOffForObjectInstance",
               e -> same(e.args[0], a.instance));
         checkSet("the attribute set of Turn Updates Off", off.args[1], a.pay);
         update("obj-unsubscribed", a.name, a.pay);
         CallbackLog.Event event = await(b.f, beforeB, "reflectAttributeValues",
               e -> Arrays.equals(tag("obj-unsubscribed"), (byte[]) e.args[2])
                     && valueOf(e.args[1], b.name) != null);
         check(same(event.args[0], b.instance), "reflected on " + Fmt.value(event.args[0]));
         flush(b.f);
         absent(b.f, beforeB, "reflectAttributeValues", e -> valueOf(e.args[1], b.pay) != null,
               "PayRate is no longer subscribed");
         // 5.7: the federate that unsubscribes is not advised that the attributes went out of scope.
         absent(b.f, beforeB, "attributesOutOfScope", e -> true, "the federate unsubscribed itself");
      });
      step(a.f, "stopRegistrationForObjectClass", () -> {
         Scenario.skipUnless(subscribed, "the subscription failed");
         int before = a.f.callbacks.size();
         int beforeB = b.f.callbacks.size();
         b.f.rti.unsubscribeObjectClass(b.objectClass);
         await(a.f, before, "stopRegistrationForObjectClass", e -> same(e.args[0], a.objectClass));
         CallbackLog.Event off = await(a.f, before, "turnUpdatesOffForObjectInstance",
               e -> same(e.args[0], a.instance));
         checkSet("the attribute set of Turn Updates Off", off.args[1], a.name);
         // Unsubscribed, B forgets the instance for good: it is not told of it again, nor of its removal.
         b.f.rti.localDeleteObjectInstance(b.instance);
         try {
            b.f.rti.getObjectInstanceName(b.instance);
            throw new Steps.CheckFailed("the locally deleted instance is still known");
         } catch (ObjectInstanceNotKnown e) {
            // expected (6.18)
         }
         a.f.rti.deleteObjectInstance(a.instance, tag("obj-end"));
         flush(b.f);
         absent(b.f, beforeB, "discoverObjectInstance", e -> same(e.args[0], a.instance),
               "B is not subscribed any more");
         absent(b.f, beforeB, "removeObjectInstance", e -> same(e.args[0], a.instance),
               "B does not know the instance");
         a.f.rti.unpublishObjectClass(a.objectClass);
         b.f.rti.setAttributeScopeAdvisorySwitch(false);
      });
   }

   /** Collects the attributes of the scope advisories of one kind for the instance until all wanted came. */
   private TreeSet<String> scope(Side side, int from, String callback, TreeSet<String> wanted) throws Exception {
      TreeSet<String> seen = new TreeSet<>();
      await(side.f, from, callback, e -> {
         if (same(e.args[0], a.instance)) {
            seen.addAll(hex((Collection<?>) e.args[1]));
         }
         return seen.containsAll(wanted);
      });
      return seen;
   }

   private void update(String tag, AttributeHandle... attributes) throws Exception {
      AttributeHandleValueMap values = a.f.rti.getAttributeHandleValueMapFactory().create(attributes.length);
      for (AttributeHandle attribute : attributes) {
         values.put(attribute, attribute == a.name ? nameValue : payValue);
      }
      a.f.rti.updateAttributeValues(a.instance, values, tag(tag));
   }
}
