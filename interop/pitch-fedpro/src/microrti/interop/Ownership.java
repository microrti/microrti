package microrti.interop;

import hla.rti1516_2025.AttributeHandle;
import hla.rti1516_2025.AttributeHandleSet;
import hla.rti1516_2025.AttributeHandleValueMap;
import hla.rti1516_2025.ObjectClassHandle;
import hla.rti1516_2025.ObjectInstanceHandle;

/**
 * Ownership management (clause 7) between two federates, on an instance of
 * {@value #OBJECT_CLASS} registered by A: negotiated divestiture, intrusive acquisition, release denied,
 * cancelled acquisition, acquisition if available, unconditional divestiture, the three answers to
 * Query Attribute Ownership, and updates by the new owner.
 */
final class Ownership extends Group {
   static final String OBJECT_CLASS = "HLAobjectRoot.Employee.Server";

   /** What one federate knows. */
   private static final class Side {
      final Federate f;
      ObjectClassHandle objectClass;
      /** Published by both: transferred by negotiation. */
      AttributeHandle pay;
      /** Published by both: transferred by intrusive acquisition. */
      AttributeHandle efficiency;
      /** Published by B only: unowned after the registration by A. */
      AttributeHandle cheerfulness;
      ObjectInstanceHandle instance;

      Side(Federate f) {
         this.f = f;
      }
   }

   private final Side a;
   private final Side b;
   private final byte[] payValue;
   private final byte[] efficiencyValue;

   Ownership(Scenario scenario, Federate a, Federate b) {
      super(scenario, "own");
      this.a = new Side(a);
      this.b = new Side(b);
      payValue = encoders.createHLAfloat32BE(17.25f).toByteArray();
      efficiencyValue = encoders.createHLAinteger16BE((short) 7).toByteArray();
   }

   void run() {
      declare();
      queries();
      negotiated();
      intrusive();
      denied();
      cancelled();
      ifAvailable();
      unconditional();
   }

   private void declare() {
      for (Side side : new Side[] {a, b}) {
         step(side.f, "handles", () -> {
            side.objectClass = side.f.rti.getObjectClassHandle(OBJECT_CLASS);
            side.pay = side.f.rti.getAttributeHandle(side.objectClass, "PayRate");
            side.efficiency = side.f.rti.getAttributeHandle(side.objectClass, "Efficiency");
            side.cheerfulness = side.f.rti.getAttributeHandle(side.objectClass, "Cheerfulness");
            info(side.f, "handles", "class=" + Fmt.value(side.objectClass) + " PayRate=" + Fmt.value(side.pay)
                  + " Efficiency=" + Fmt.value(side.efficiency) + " Cheerfulness=" + Fmt.value(side.cheerfulness));
         });
      }
      step(a.f, "publishObjectClassAttributes", () -> a.f.rti.publishObjectClassAttributes(
            need(a.objectClass, "object class handle"), set(a.f, a.pay, a.efficiency)));
      step(b.f, "publishObjectClassAttributes", () -> b.f.rti.publishObjectClassAttributes(
            need(b.objectClass, "object class handle"), set(b.f, b.pay, b.efficiency, b.cheerfulness)));
      step(a.f, "subscribeObjectClassAttributes", () -> a.f.rti.subscribeObjectClassAttributes(
            need(a.objectClass, "object class handle"), set(a.f, a.pay, a.efficiency, a.cheerfulness)));
      step(b.f, "subscribeObjectClassAttributes", () -> b.f.rti.subscribeObjectClassAttributes(
            need(b.objectClass, "object class handle"), set(b.f, b.pay, b.efficiency)));
      int[] mark = {-1};
      step(a.f, "registerObjectInstance", () -> {
         int before = b.f.callbacks.size();
         a.instance = a.f.rti.registerObjectInstance(need(a.objectClass, "object class handle"));
         mark[0] = before;
         info(a.f, "registerObjectInstance", "instance=" + Fmt.value(a.instance));
      });
      step(b.f, "discoverObjectInstance", () -> {
         CallbackLog.Event event = await(b.f, need(mark[0], "the registration"), "discoverObjectInstance",
               e -> same(e.args[0], a.instance));
         b.instance = (ObjectInstanceHandle) event.args[0];
         check(same(event.args[1], b.objectClass), "discovered as " + Fmt.value(event.args[1]));
      });
   }

   /** Is Attribute Owned By Federate (7.19) and the answers to Query Attribute Ownership (7.17, 7.18). */
   private void queries() {
      step("isAttributeOwnedByFederate", () -> {
         owned(a, a.pay, true, "PayRate after the registration");
         owned(a, a.efficiency, true, "Efficiency after the registration");
         owned(a, a.cheerfulness, false, "Cheerfulness, which A does not publish");
         owned(b, b.pay, false, "PayRate after the registration");
      });
      int[] mark = {-1};
      step(b.f, "queryAttributeOwnership", () -> {
         int before = b.f.callbacks.size();
         b.f.rti.queryAttributeOwnership(need(b.instance, "object instance"), set(b.f, b.pay, b.cheerfulness));
         mark[0] = before;
      });
      step(b.f, "informAttributeOwnership", () -> {
         CallbackLog.Event event = await(b.f, need(mark[0], "the query"), "informAttributeOwnership",
               e -> same(e.args[0], b.instance));
         checkSet("the owned attribute set", event.args[1], b.pay);
         check(same(event.args[2], a.f.handle), "the owner is " + Fmt.value(event.args[2]) + ", expected A");
      });
      step(b.f, "attributeIsNotOwned", () -> {
         CallbackLog.Event event = await(b.f, need(mark[0], "the query"), "attributeIsNotOwned",
               e -> same(e.args[0], b.instance));
         checkSet("the unowned attribute set", event.args[1], b.cheerfulness);
      });
   }

   /** 7.3 to 7.8: A offers PayRate, B asks for it, A confirms. */
   private void negotiated() {
      byte[] divest = tag("own-divest");
      byte[] acquire = tag("own-acquire");
      byte[] confirm = tag("own-confirm");
      int[] offered = {-1};
      step(a.f, "negotiatedAttributeOwnershipDivestiture", () -> {
         int before = b.f.callbacks.size();
         a.f.rti.negotiatedAttributeOwnershipDivestiture(need(a.instance, "object instance"), set(a.f, a.pay),
               divest);
         offered[0] = before;
      });
      step(b.f, "requestAttributeOwnershipAssumption", () -> {
         CallbackLog.Event event = await(b.f, need(offered[0], "the divestiture"),
               "requestAttributeOwnershipAssumption", e -> same(e.args[0], b.instance));
         checkSet("the offered attribute set", event.args[1], b.pay);
         Scenario.checkBytes("user-supplied tag", divest, (byte[]) event.args[2]);
      });
      int[] asked = {-1};
      step(b.f, "attributeOwnershipAcquisition", () -> {
         need(offered[0], "the divestiture");
         int before = a.f.callbacks.size();
         b.f.rti.attributeOwnershipAcquisition(need(b.instance, "object instance"), set(b.f, b.pay), acquire);
         asked[0] = before;
      });
      step(a.f, "requestDivestitureConfirmation", () -> {
         CallbackLog.Event event = await(a.f, need(asked[0], "the acquisition"), "requestDivestitureConfirmation",
               e -> same(e.args[0], a.instance));
         checkSet("the released attribute set", event.args[1], a.pay);
         Scenario.checkBytes("user-supplied tag", acquire, (byte[]) event.args[2]);
         // 7.5: ownership is not lost before the confirmation.
         owned(a, a.pay, true, "PayRate before Confirm Divestiture");
         owned(b, b.pay, false, "PayRate before Confirm Divestiture");
      });
      int[] confirmed = {-1};
      step(a.f, "confirmDivestiture", () -> {
         need(asked[0], "the acquisition");
         int before = b.f.callbacks.size();
         a.f.rti.confirmDivestiture(a.instance, set(a.f, a.pay), confirm);
         confirmed[0] = before;
      });
      step(b.f, "attributeOwnershipAcquisitionNotification", () -> {
         CallbackLog.Event event = await(b.f, need(confirmed[0], "the confirmation"),
               "attributeOwnershipAcquisitionNotification", e -> same(e.args[0], b.instance));
         checkSet("the secured attribute set", event.args[1], b.pay);
         Scenario.checkBytes("user-supplied tag", confirm, (byte[]) event.args[2]);
         owned(a, a.pay, false, "PayRate after the negotiated divestiture");
         owned(b, b.pay, true, "PayRate after the negotiated divestiture");
         owned(a, a.efficiency, true, "Efficiency, which was not divested");
      });
      inform(a, a.pay, b.f, "AfterDivestiture");
      updateAndReflect(b, a, b.pay, a.pay, payValue, "PayRate");
   }

   /** 7.8, 7.11, 7.13: B asks for Efficiency, which A is not divesting; A lets it go. */
   private void intrusive() {
      byte[] acquire = tag("own-intrusive");
      byte[] wanted = tag("own-if-wanted");
      int[] asked = {-1};
      step(b.f, "attributeOwnershipAcquisition-intrusive", () -> {
         int before = a.f.callbacks.size();
         b.f.rti.attributeOwnershipAcquisition(need(b.instance, "object instance"), set(b.f, b.efficiency),
               acquire);
         asked[0] = before;
      });
      step(a.f, "requestAttributeOwnershipRelease", () -> {
         CallbackLog.Event event = await(a.f, need(asked[0], "the acquisition"),
               "requestAttributeOwnershipRelease", e -> same(e.args[0], a.instance));
         checkSet("the candidate attribute set", event.args[1], a.efficiency);
         Scenario.checkBytes("user-supplied tag", acquire, (byte[]) event.args[2]);
         owned(a, a.efficiency, true, "Efficiency before the release");
      });
      int[] released = {-1};
      step(a.f, "attributeOwnershipDivestitureIfWanted", () -> {
         need(asked[0], "the acquisition");
         int before = b.f.callbacks.size();
         // PayRate is no longer owned by A, Efficiency is wanted by B: only the latter may be divested.
         AttributeHandleSet divested = a.f.rti.attributeOwnershipDivestitureIfWanted(a.instance,
               set(a.f, a.efficiency), wanted);
         released[0] = before;
         checkSet("the divested attribute set", divested, a.efficiency);
      });
      step(b.f, "attributeOwnershipAcquisitionNotification-intrusive", () -> {
         CallbackLog.Event event = await(b.f, need(released[0], "the divestiture"),
               "attributeOwnershipAcquisitionNotification", e -> same(e.args[0], b.instance));
         checkSet("the secured attribute set", event.args[1], b.efficiency);
         Scenario.checkBytes("user-supplied tag", wanted, (byte[]) event.args[2]);
         owned(a, a.efficiency, false, "Efficiency after the release");
         owned(b, b.efficiency, true, "Efficiency after the release");
      });
      updateAndReflect(b, a, b.efficiency, a.efficiency, efficiencyValue, "Efficiency");
   }

   /** 7.12: A asks PayRate back, B refuses; the acquisition ends with Attribute Ownership Unavailable. */
   private void denied() {
      byte[] acquire = tag("own-back");
      byte[] deny = tag("own-denied");
      int[] asked = {-1};
      int[] own = {-1};
      step(a.f, "attributeOwnershipAcquisition-denied", () -> {
         int before = b.f.callbacks.size();
         int mine = a.f.callbacks.size();
         a.f.rti.attributeOwnershipAcquisition(need(a.instance, "object instance"), set(a.f, a.pay), acquire);
         asked[0] = before;
         own[0] = mine;
      });
      step(b.f, "requestAttributeOwnershipRelease-denied", () -> {
         CallbackLog.Event event = await(b.f, need(asked[0], "the acquisition"),
               "requestAttributeOwnershipRelease", e -> same(e.args[0], b.instance));
         checkSet("the candidate attribute set", event.args[1], b.pay);
         Scenario.checkBytes("user-supplied tag", acquire, (byte[]) event.args[2]);
      });
      step(b.f, "attributeOwnershipReleaseDenied", () -> {
         need(asked[0], "the acquisition");
         b.f.rti.attributeOwnershipReleaseDenied(b.instance, set(b.f, b.pay), deny);
      });
      step(a.f, "attributeOwnershipUnavailable-denied", () -> {
         CallbackLog.Event event = await(a.f, need(own[0], "the acquisition"), "attributeOwnershipUnavailable",
               e -> same(e.args[0], a.instance));
         checkSet("the unavailable attribute set", event.args[1], a.pay);
         Scenario.checkBytes("user-supplied tag", deny, (byte[]) event.args[2]);
         owned(b, b.pay, true, "PayRate after the refusal");
         owned(a, a.pay, false, "PayRate after the refusal");
      });
   }

   /** 7.15, 7.16: A asks for Efficiency and withdraws the request before B answered. */
   private void cancelled() {
      byte[] acquire = tag("own-cancelled");
      int[] asked = {-1};
      step(a.f, "attributeOwnershipAcquisition-cancelled", () -> {
         int before = b.f.callbacks.size();
         a.f.rti.attributeOwnershipAcquisition(need(a.instance, "object instance"), set(a.f, a.efficiency),
               acquire);
         asked[0] = before;
      });
      step(b.f, "requestAttributeOwnershipRelease-cancelled", () -> {
         CallbackLog.Event event = await(b.f, need(asked[0], "the acquisition"),
               "requestAttributeOwnershipRelease", e -> same(e.args[0], b.instance));
         checkSet("the candidate attribute set", event.args[1], b.efficiency);
         Scenario.checkBytes("user-supplied tag", acquire, (byte[]) event.args[2]);
      });
      int[] cancelled = {-1};
      step(a.f, "cancelAttributeOwnershipAcquisition", () -> {
         need(asked[0], "the acquisition");
         int before = a.f.callbacks.size();
         a.f.rti.cancelAttributeOwnershipAcquisition(a.instance, set(a.f, a.efficiency));
         cancelled[0] = before;
      });
      step(a.f, "confirmAttributeOwnershipAcquisitionCancellation", () -> {
         CallbackLog.Event event = await(a.f, need(cancelled[0], "the cancellation"),
               "confirmAttributeOwnershipAcquisitionCancellation", e -> same(e.args[0], a.instance));
         checkSet("the cancelled attribute set", event.args[1], a.efficiency);
         owned(b, b.efficiency, true, "Efficiency after the cancelled acquisition");
         // The acquisition is over: B has nothing left to give.
         AttributeHandleSet divested = b.f.rti.attributeOwnershipDivestitureIfWanted(b.instance,
               set(b.f, b.efficiency), tag("own-nobody"));
         check(divested.isEmpty(), "B divested " + Fmt.value(divested) + " although nobody wants it any more");
      });
   }

   /** 7.9, 7.10: an owned attribute is unavailable, an unowned one is acquired at once. */
   private void ifAvailable() {
      byte[] tagA = tag("own-if-available-a");
      byte[] tagB = tag("own-if-available-b");
      int[] asked = {-1};
      step(a.f, "attributeOwnershipAcquisitionIfAvailable", () -> {
         int before = a.f.callbacks.size();
         int other = b.f.callbacks.size();
         a.f.rti.attributeOwnershipAcquisitionIfAvailable(need(a.instance, "object instance"), set(a.f, a.pay),
               tagA);
         asked[0] = before;
         // 7.9: the owner is not asked to release.
         flush(b.f);
         absent(b.f, other, "requestAttributeOwnershipRelease", e -> true, "acquisition if available");
      });
      step(a.f, "attributeOwnershipUnavailable", () -> {
         CallbackLog.Event event = await(a.f, need(asked[0], "the acquisition"), "attributeOwnershipUnavailable",
               e -> same(e.args[0], a.instance));
         checkSet("the unavailable attribute set", event.args[1], a.pay);
      });
      int[] free = {-1};
      step(b.f, "attributeOwnershipAcquisitionIfAvailable", () -> {
         int before = b.f.callbacks.size();
         b.f.rti.attributeOwnershipAcquisitionIfAvailable(need(b.instance, "object instance"),
               set(b.f, b.cheerfulness), tagB);
         free[0] = before;
      });
      step(b.f, "attributeOwnershipAcquisitionNotification-ifAvailable", () -> {
         CallbackLog.Event event = await(b.f, need(free[0], "the acquisition"),
               "attributeOwnershipAcquisitionNotification", e -> same(e.args[0], b.instance));
         checkSet("the secured attribute set", event.args[1], b.cheerfulness);
         owned(b, b.cheerfulness, true, "Cheerfulness after the acquisition");
      });
   }

   /** 7.2, 7.4: B drops Efficiency; A, which publishes it, is offered it and takes it. */
   private void unconditional() {
      byte[] drop = tag("own-unconditional");
      byte[] take = tag("own-take");
      int[] dropped = {-1};
      int[] own = {-1};
      step(b.f, "unconditionalAttributeOwnershipDivestiture", () -> {
         int before = a.f.callbacks.size();
         int mine = b.f.callbacks.size();
         b.f.rti.unconditionalAttributeOwnershipDivestiture(need(b.instance, "object instance"),
               set(b.f, b.efficiency), drop);
         dropped[0] = before;
         own[0] = mine;
         owned(b, b.efficiency, false, "Efficiency after the unconditional divestiture");
      });
      step(a.f, "requestAttributeOwnershipAssumption", () -> {
         CallbackLog.Event event = await(a.f, need(dropped[0], "the divestiture"),
               "requestAttributeOwnershipAssumption", e -> same(e.args[0], a.instance));
         checkSet("the offered attribute set", event.args[1], a.efficiency);
         Scenario.checkBytes("user-supplied tag", drop, (byte[]) event.args[2]);
         // 7.4: the divesting federate is not asked to assume what it has just dropped.
         flush(b.f);
         absent(b.f, own[0], "requestAttributeOwnershipAssumption", e -> true, "unconditional divestiture");
      });
      int[] queried = {-1};
      step(a.f, "queryAttributeOwnership-unowned", () -> {
         need(dropped[0], "the divestiture");
         int before = a.f.callbacks.size();
         a.f.rti.queryAttributeOwnership(a.instance, set(a.f, a.efficiency));
         queried[0] = before;
      });
      step(a.f, "attributeIsNotOwned", () -> {
         CallbackLog.Event event = await(a.f, need(queried[0], "the query"), "attributeIsNotOwned",
               e -> same(e.args[0], a.instance));
         checkSet("the unowned attribute set", event.args[1], a.efficiency);
      });
      int[] asked = {-1};
      step(a.f, "attributeOwnershipAcquisition-unowned", () -> {
         need(dropped[0], "the divestiture");
         int before = a.f.callbacks.size();
         a.f.rti.attributeOwnershipAcquisition(a.instance, set(a.f, a.efficiency), take);
         asked[0] = before;
      });
      step(a.f, "attributeOwnershipAcquisitionNotification", () -> {
         CallbackLog.Event event = await(a.f, need(asked[0], "the acquisition"),
               "attributeOwnershipAcquisitionNotification", e -> same(e.args[0], a.instance));
         checkSet("the secured attribute set", event.args[1], a.efficiency);
         owned(a, a.efficiency, true, "Efficiency at the end");
      });
      inform(b, b.efficiency, a.f, "AtTheEnd");
   }

   private void inform(Side asker, AttributeHandle attribute, Federate owner, String suffix) {
      step(asker.f, "informAttributeOwnership" + suffix, () -> {
         int before = asker.f.callbacks.size();
         asker.f.rti.queryAttributeOwnership(need(asker.instance, "object instance"), set(asker.f, attribute));
         CallbackLog.Event event = await(asker.f, before, "informAttributeOwnership",
               e -> same(e.args[0], asker.instance));
         checkSet("the owned attribute set", event.args[1], attribute);
         check(same(event.args[2], owner.handle), "the owner is " + Fmt.value(event.args[2]) + ", expected "
               + Fmt.value(owner.handle));
      });
   }

   /** The new owner updates the attribute; the former owner, a subscriber, must reflect it. */
   private void updateAndReflect(Side from, Side to, AttributeHandle sent, AttributeHandle received, byte[] value,
         String attributeName) {
      byte[] tag = tag("own-update-" + attributeName);
      int[] mark = {-1};
      step(from.f, "updateAttributeValues-" + attributeName, () -> {
         int before = to.f.callbacks.size();
         AttributeHandleValueMap values = from.f.rti.getAttributeHandleValueMapFactory().create(1);
         values.put(need(sent, "attribute handle"), value);
         from.f.rti.updateAttributeValues(need(from.instance, "object instance"), values, tag);
         mark[0] = before;
      });
      step(to.f, "reflectAttributeValues-" + attributeName, () -> {
         CallbackLog.Event event = await(to.f, need(mark[0], "the update"), "reflectAttributeValues",
               e -> same(e.args[0], to.instance));
         Scenario.checkBytes("attribute " + attributeName, value, valueOf(event.args[1], received));
         Scenario.checkBytes("user-supplied tag", tag, (byte[]) event.args[2]);
         check(same(event.args[4], from.f.handle), "producing federate is " + Fmt.value(event.args[4]));
      });
   }

   private static void owned(Side side, AttributeHandle attribute, boolean expected, String what) throws Exception {
      boolean owned = side.f.rti.isAttributeOwnedByFederate(need(side.instance, "object instance"),
            need(attribute, "attribute handle"));
      check(owned == expected, side.f.label + " " + (owned ? "owns " : "does not own ") + what);
   }
}
