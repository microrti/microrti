package microrti.interop;

import hla.rti1516_2025.AttributeHandleValueMap;
import hla.rti1516_2025.AttributeRegionAssociation;
import hla.rti1516_2025.AttributeSetRegionSetPairList;
import hla.rti1516_2025.DimensionHandle;
import hla.rti1516_2025.DimensionHandleSet;
import hla.rti1516_2025.ObjectInstanceHandle;
import hla.rti1516_2025.RangeBounds;
import hla.rti1516_2025.RegionHandle;
import hla.rti1516_2025.RegionHandleSet;
import hla.rti1516_2025.exceptions.InvalidRangeBound;
import hla.rti1516_2025.exceptions.InvalidRegion;
import hla.rti1516_2025.exceptions.RegionInUseForUpdateOrSubscription;

import java.util.Arrays;
import java.util.Collection;

/**
 * Data distribution management (clause 9). The sender registers, updates and sends with regions; the
 * receiver subscribes with regions. Every proof of a non-delivery has a positive witness: a later
 * message that overlaps and is received.
 *
 * <p>The receiver is federate A and the sender federate B, the reverse of the base scenario, so that the
 * subscriptions of the base scenario stay as they are.
 */
final class Ddm extends Group {
   static final String DIMENSION_FLAVOR = "SodaFlavor";
   static final String DIMENSION_SERVER = "ServerId";
   static final long FLAVOR_UPPER_BOUND = 4;
   static final long SERVER_UPPER_BOUND = 20;

   private final Federate r;
   private final Federate t;
   private DimensionHandle flavorR;
   private DimensionHandle serverR;
   private DimensionHandle flavorT;
   private DimensionHandle serverT;
   /** Receiver: SodaFlavor [0,2) and ServerId [5,10). */
   private RegionHandle subscribed;
   private RegionHandle subscribedInteraction;
   /** Sender: SodaFlavor [1,2), then [3,4). */
   private RegionHandle inside;
   /** Sender: SodaFlavor [2,4), then [0,1). */
   private RegionHandle outside;
   private RegionHandle interactionInside;
   private RegionHandle interactionOutside;
   private ObjectInstanceHandle instanceInside;
   private ObjectInstanceHandle instanceOutside;
   private boolean subscribedObjects;
   private boolean subscribedInteractions;
   private final byte[] value;

   Ddm(Scenario scenario, Federate receiver, Federate sender) {
      super(scenario, "ddm");
      r = receiver;
      t = sender;
      value = encoders.createHLAinteger32BE(103).toByteArray();
   }

   void run() {
      dimensions();
      regions();
      objects();
      regionChanges();
      associations();
      requestUpdate();
      interactions();
      end();
   }

   private void dimensions() {
      for (Federate f : new Federate[] {r, t}) {
         step(f, "dimensions", () -> {
            DimensionHandle flavor = f.rti.getDimensionHandle(DIMENSION_FLAVOR);
            DimensionHandle server = f.rti.getDimensionHandle(DIMENSION_SERVER);
            if (f == r) {
               flavorR = flavor;
               serverR = server;
            } else {
               flavorT = flavor;
               serverT = server;
            }
            info(f, "dimensions", DIMENSION_FLAVOR + "=" + Fmt.value(flavor) + " " + DIMENSION_SERVER + "="
                  + Fmt.value(server));
            check(DIMENSION_FLAVOR.equals(f.rti.getDimensionName(flavor)), "dimension name is "
                  + f.rti.getDimensionName(flavor));
            long upper = f.rti.getDimensionUpperBound(flavor);
            check(upper == FLAVOR_UPPER_BOUND, DIMENSION_FLAVOR + " upper bound is " + upper);
            upper = f.rti.getDimensionUpperBound(server);
            check(upper == SERVER_UPPER_BOUND, DIMENSION_SERVER + " upper bound is " + upper);
            DimensionHandleSet ofClass = f.rti.getAvailableDimensionsForObjectClass(
                  need(f.objectClass, "object class handle"));
            DimensionHandleSet ofInteraction = f.rti.getAvailableDimensionsForInteractionClass(
                  need(f.interactionClass, "interaction class handle"));
            info(f, "dimensions", "objectClass=" + Fmt.value(ofClass) + " interactionClass="
                  + Fmt.value(ofInteraction));
            check(hex(ofClass).containsAll(hex(flavor)), DIMENSION_FLAVOR + " is not available for the object class");
            checkSet("the dimensions of the interaction class", ofInteraction, server);
         });
      }
      step("sameDimensionHandles", () -> {
         check(same(need(flavorR, "dimension handle"), flavorT), "the federates got different handles for "
               + DIMENSION_FLAVOR);
         check(same(need(serverR, "dimension handle"), serverT), "the federates got different handles for "
               + DIMENSION_SERVER);
      });
   }

   private void regions() {
      step(r, "createRegion", () -> {
         subscribed = region(r, need(flavorR, "dimension handle"), 0, 2);
         subscribedInteraction = region(r, need(serverR, "dimension handle"), 5, 10);
         info(r, "createRegion", "object=" + Fmt.value(subscribed) + " interaction="
               + Fmt.value(subscribedInteraction));
      });
      step(r, "getRangeBounds", () -> {
         RangeBounds bounds = r.rti.getRangeBounds(need(subscribed, "region"), flavorR);
         check(bounds.lower == 0 && bounds.upper == 2, "bounds are [" + bounds.lower + "," + bounds.upper + ")");
         checkSet("the dimensions of the region", r.rti.getDimensionHandleSet(subscribed), flavorR);
      });
      step(r, "setRangeBounds-invalid", () -> {
         // 9.1.1, 10.31: a range lies within [0, upper bound of the dimension).
         RegionHandle region = region(r, need(flavorR, "dimension handle"), 0, 1);
         try {
            r.rti.setRangeBounds(region, flavorR, new RangeBounds(0, FLAVOR_UPPER_BOUND + 1));
            throw new Steps.CheckFailed("a range beyond the upper bound of the dimension was accepted");
         } catch (InvalidRangeBound e) {
            // expected
         }
         RangeBounds bounds = r.rti.getRangeBounds(region, flavorR);
         check(bounds.lower == 0 && bounds.upper == 1, "bounds are [" + bounds.lower + "," + bounds.upper
               + ") after the refused change");
         r.rti.deleteRegion(region);
      });
      step(t, "createRegion", () -> {
         inside = region(t, need(flavorT, "dimension handle"), 1, 2);
         outside = region(t, flavorT, 2, 4);
         interactionInside = region(t, need(serverT, "dimension handle"), 6, 7);
         interactionOutside = region(t, serverT, 12, 20);
         info(t, "createRegion", "inside=" + Fmt.value(inside) + " outside=" + Fmt.value(outside));
      });
   }

   private void objects() {
      step(r, "setConveyRegionDesignatorSetsSwitch", () -> {
         r.rti.setConveyRegionDesignatorSetsSwitch(true);
         check(r.rti.getConveyRegionDesignatorSetsSwitch(), "the switch reads false after it was enabled");
      });
      step(r, "subscribeObjectClassAttributesWithRegions", () -> {
         r.rti.subscribeObjectClassAttributesWithRegions(need(r.objectClass, "object class handle"),
               pairs(r, need(subscribed, "region")));
         subscribedObjects = true;
      });
      step(t, "publishObjectClassAttributes", () -> t.rti.publishObjectClassAttributes(
            need(t.objectClass, "object class handle"), set(t, t.attributeCups, t.attributeFlavor)));
      int[] mark = {-1};
      step(t, "registerObjectInstanceWithRegions", () -> {
         Scenario.skipUnless(subscribedObjects, "the subscription failed");
         int before = r.callbacks.size();
         instanceOutside = t.rti.registerObjectInstanceWithRegions(t.objectClass, pairs(t, need(outside, "region")));
         instanceInside = t.rti.registerObjectInstanceWithRegions(t.objectClass, pairs(t, need(inside, "region")));
         mark[0] = before;
         info(t, "registerObjectInstanceWithRegions", "inside=" + Fmt.value(instanceInside) + " outside="
               + Fmt.value(instanceOutside));
      });
      step(r, "discoverObjectInstance", () -> {
         // The instance registered second is the witness: the first one, out of the region, is not there.
         await(r, need(mark[0], "the registration"), "discoverObjectInstance", e -> same(e.args[0], instanceInside));
         absent(r, mark[0], "discoverObjectInstance", e -> same(e.args[0], instanceOutside),
               "the update region [2,4) does not overlap the subscription region [0,2)");
      });
      int[] updated = {-1};
      step(t, "updateAttributeValues", () -> {
         need(mark[0], "the registration");
         int before = r.callbacks.size();
         update(instanceOutside, "ddm-out");
         update(instanceInside, "ddm-in");
         updated[0] = before;
      });
      step(r, "reflectAttributeValues", () -> {
         CallbackLog.Event event = await(r, need(updated[0], "the update"), "reflectAttributeValues",
               e -> Arrays.equals(tag("ddm-in"), (byte[]) e.args[2]));
         check(same(event.args[0], instanceInside), "reflected on " + Fmt.value(event.args[0]));
         Scenario.checkBytes("attribute Flavor", value, valueOf(event.args[1], r.attributeFlavor));
         check(same(event.args[4], t.handle), "producing federate is " + Fmt.value(event.args[4]));
         absent(r, updated[0], "reflectAttributeValues", e -> Arrays.equals(tag("ddm-out"), (byte[]) e.args[2]),
               "the update region [2,4) does not overlap the subscription region [0,2)");
         // 6.11, 9.1: with the switch enabled the reflection carries the update regions of the sender.
         checkConveyed(event.args[5], flavorR, 1, 2);
      });
   }

   /** 9.3: moving a region changes what is delivered, in both directions. */
   private void regionChanges() {
      int[] moved = {-1};
      step(t, "commitRegionModifications-intoScope", () -> {
         need(instanceOutside, "object instance");
         int before = r.callbacks.size();
         t.rti.setRangeBounds(need(outside, "region"), flavorT, new RangeBounds(0, 1));
         commit(t, outside);
         moved[0] = before;
      });
      step(r, "discoverObjectInstance-afterCommit", () -> {
         int from = need(moved[0], "the region change");
         update(instanceOutside, "ddm-now-in");
         CallbackLog.Event event = await(r, from, "reflectAttributeValues",
               e -> Arrays.equals(tag("ddm-now-in"), (byte[]) e.args[2]));
         check(same(event.args[0], instanceOutside), "reflected on " + Fmt.value(event.args[0]));
         CallbackLog.Event discovery = r.callbacks.find(from, "discoverObjectInstance",
               e -> same(e.args[0], instanceOutside));
         check(discovery != null, "the instance was reflected but never discovered");
         check(r.callbacks.indexOf(discovery) < r.callbacks.indexOf(event), "reflected before it was discovered");
         checkConveyed(event.args[5], flavorR, 0, 1);
      });
      step(t, "commitRegionModifications-outOfScope", () -> {
         need(instanceInside, "object instance");
         int before = r.callbacks.size();
         t.rti.setRangeBounds(need(inside, "region"), flavorT, new RangeBounds(3, 4));
         // 9.3: nothing changes before the commit.
         update(instanceInside, "ddm-uncommitted");
         commit(t, inside);
         update(instanceInside, "ddm-moved-out");
         update(instanceOutside, "ddm-witness-1");
         await(r, before, "reflectAttributeValues", e -> Arrays.equals(tag("ddm-witness-1"), (byte[]) e.args[2]));
         check(r.callbacks.find(before, "reflectAttributeValues",
               e -> Arrays.equals(tag("ddm-uncommitted"), (byte[]) e.args[2])) != null,
               "an update sent before the commit of a region change was not reflected");
         absent(r, before, "reflectAttributeValues", e -> Arrays.equals(tag("ddm-moved-out"), (byte[]) e.args[2]),
               "the update region moved to [3,4)");
      });
   }

   /** 9.6, 9.7: a second region for one attribute, and back. */
   private void associations() {
      step(t, "associateRegionsForUpdates", () -> {
         need(instanceInside, "object instance");
         int before = r.callbacks.size();
         AttributeSetRegionSetPairList pairs = t.rti.getAttributeSetRegionSetPairListFactory().create(1);
         pairs.add(new AttributeRegionAssociation(set(t, t.attributeFlavor), regions(t, need(outside, "region"))));
         t.rti.associateRegionsForUpdates(instanceInside, pairs);
         update(instanceInside, "ddm-associated");
         CallbackLog.Event event = await(r, before, "reflectAttributeValues",
               e -> Arrays.equals(tag("ddm-associated"), (byte[]) e.args[2]));
         check(same(event.args[0], instanceInside), "reflected on " + Fmt.value(event.args[0]));
         // NumberCups kept its region [3,4): only Flavor may arrive.
         checkSet("the reflected attribute set", ((java.util.Map<?, ?>) event.args[1]).keySet(), r.attributeFlavor);
      });
      step(t, "unassociateRegionsForUpdates", () -> {
         need(instanceInside, "object instance");
         int before = r.callbacks.size();
         AttributeSetRegionSetPairList pairs = t.rti.getAttributeSetRegionSetPairListFactory().create(1);
         pairs.add(new AttributeRegionAssociation(set(t, t.attributeFlavor), regions(t, need(outside, "region"))));
         t.rti.unassociateRegionsForUpdates(instanceInside, pairs);
         update(instanceInside, "ddm-unassociated");
         update(instanceOutside, "ddm-witness-2");
         await(r, before, "reflectAttributeValues", e -> Arrays.equals(tag("ddm-witness-2"), (byte[]) e.args[2]));
         absent(r, before, "reflectAttributeValues",
               e -> Arrays.equals(tag("ddm-unassociated"), (byte[]) e.args[2]), "the region was unassociated");
      });
   }

   /** 9.13: only the owners of instance attributes whose update regions overlap are asked. */
   private void requestUpdate() {
      byte[] tag = tag("ddm-request");
      int[] mark = {-1};
      step(r, "requestAttributeValueUpdateWithRegions", () -> {
         need(instanceInside, "object instance");
         int before = t.callbacks.size();
         AttributeSetRegionSetPairList pairs = r.rti.getAttributeSetRegionSetPairListFactory().create(1);
         pairs.add(new AttributeRegionAssociation(set(r, r.attributeFlavor), regions(r, need(subscribed, "region"))));
         r.rti.requestAttributeValueUpdateWithRegions(r.objectClass, pairs, tag);
         mark[0] = before;
      });
      step(t, "provideAttributeValueUpdate", () -> {
         CallbackLog.Event event = await(t, need(mark[0], "the request"), "provideAttributeValueUpdate",
               e -> same(e.args[0], instanceOutside));
         checkSet("the requested attribute set", event.args[1], t.attributeFlavor);
         Scenario.checkBytes("user-supplied tag", tag, (byte[]) event.args[2]);
         flush(t);
         absent(t, mark[0], "provideAttributeValueUpdate", e -> same(e.args[0], instanceInside),
               "the update region [3,4) does not overlap the requested region [0,2)");
      });
   }

   private void interactions() {
      step(r, "subscribeInteractionClassWithRegions", () -> {
         r.rti.subscribeInteractionClassWithRegions(need(r.interactionClass, "interaction class handle"),
               regions(r, need(subscribedInteraction, "region")));
         subscribedInteractions = true;
      });
      step(t, "publishInteractionClass", () -> t.rti.publishInteractionClass(
            need(t.interactionClass, "interaction class handle")));
      int[] mark = {-1};
      step(t, "sendInteractionWithRegions", () -> {
         Scenario.skipUnless(subscribedInteractions, "the subscription failed");
         int before = r.callbacks.size();
         t.rti.sendInteractionWithRegions(t.interactionClass, s.parameters(t),
               regions(t, need(interactionOutside, "region")), tag("ddm-interaction-out"));
         t.rti.sendInteractionWithRegions(t.interactionClass, s.parameters(t),
               regions(t, need(interactionInside, "region")), tag("ddm-interaction-in"));
         mark[0] = before;
      });
      step(r, "receiveInteraction", () -> {
         CallbackLog.Event event = await(r, need(mark[0], "the interaction"), "receiveInteraction",
               e -> Arrays.equals(tag("ddm-interaction-in"), (byte[]) e.args[2]));
         s.checkParameters(r, event);
         check(same(event.args[4], t.handle), "producing federate is " + Fmt.value(event.args[4]));
         absent(r, mark[0], "receiveInteraction",
               e -> Arrays.equals(tag("ddm-interaction-out"), (byte[]) e.args[2]),
               "the region [12,20) does not overlap the subscription region [5,10)");
         checkConveyed(event.args[5], serverR, 6, 7);
      });
   }

   private void end() {
      step(r, "deleteRegion-inUse", () -> {
         Scenario.skipUnless(subscribedObjects, "the subscription failed");
         try {
            r.rti.deleteRegion(need(subscribed, "region"));
            throw new Steps.CheckFailed("a region used by a subscription was deleted");
         } catch (RegionInUseForUpdateOrSubscription e) {
            // expected (9.4)
         }
      });
      step(r, "unsubscribeObjectClassAttributesWithRegions", () -> {
         Scenario.skipUnless(subscribedObjects, "the subscription failed");
         int before = r.callbacks.size();
         r.rti.unsubscribeObjectClassAttributesWithRegions(r.objectClass, pairs(r, subscribed));
         update(need(instanceOutside, "object instance"), "ddm-unsubscribed");
         flush(r);
         absent(r, before, "reflectAttributeValues", e -> Arrays.equals(tag("ddm-unsubscribed"), (byte[]) e.args[2]),
               "the subscription with regions was removed");
      });
      step(r, "unsubscribeInteractionClassWithRegions", () -> {
         Scenario.skipUnless(subscribedInteractions, "the subscription failed");
         int before = r.callbacks.size();
         r.rti.unsubscribeInteractionClassWithRegions(r.interactionClass, regions(r, subscribedInteraction));
         t.rti.sendInteractionWithRegions(t.interactionClass, s.parameters(t),
               regions(t, need(interactionInside, "region")), tag("ddm-interaction-unsubscribed"));
         flush(r);
         absent(r, before, "receiveInteraction", e -> true, "the subscription with regions was removed");
      });
      step(r, "deleteRegion", () -> {
         r.rti.deleteRegion(need(subscribed, "region"));
         r.rti.deleteRegion(need(subscribedInteraction, "region"));
         try {
            r.rti.getRangeBounds(subscribed, flavorR);
            throw new Steps.CheckFailed("a deleted region still has range bounds");
         } catch (InvalidRegion e) {
            // expected
         }
         r.rti.setConveyRegionDesignatorSetsSwitch(false);
      });
   }

   private RegionHandle region(Federate f, DimensionHandle dimension, long lower, long upper) throws Exception {
      DimensionHandleSet dimensions = f.rti.getDimensionHandleSetFactory().create();
      dimensions.add(dimension);
      RegionHandle region = f.rti.createRegion(dimensions);
      f.rti.setRangeBounds(region, dimension, new RangeBounds(lower, upper));
      commit(f, region);
      return region;
   }

   private static void commit(Federate f, RegionHandle region) throws Exception {
      f.rti.commitRegionModifications(regions(f, region));
   }

   private static RegionHandleSet regions(Federate f, RegionHandle region) throws Exception {
      RegionHandleSet regions = f.rti.getRegionHandleSetFactory().create();
      regions.add(region);
      return regions;
   }

   /** Both attributes of the scenario's object class, with one region. */
   private static AttributeSetRegionSetPairList pairs(Federate f, RegionHandle region) throws Exception {
      AttributeSetRegionSetPairList pairs = f.rti.getAttributeSetRegionSetPairListFactory().create(1);
      pairs.add(new AttributeRegionAssociation(set(f, f.attributeCups, f.attributeFlavor), regions(f, region)));
      return pairs;
   }

   private void update(ObjectInstanceHandle instance, String tag) throws Exception {
      AttributeHandleValueMap values = t.rti.getAttributeHandleValueMapFactory().create(2);
      values.put(t.attributeCups, s.cups);
      values.put(t.attributeFlavor, value);
      t.rti.updateAttributeValues(instance, values, tag(tag));
   }

   /** The conveyed regions must hold one region with these bounds in the given dimension. */
   private void checkConveyed(Object conveyed, DimensionHandle dimension, long lower, long upper) throws Exception {
      check(conveyed instanceof Collection, "no sent regions although Convey Region Designator Sets is enabled");
      StringBuilder seen = new StringBuilder();
      boolean found = false;
      for (Object region : (Collection<?>) conveyed) {
         for (DimensionHandle d : r.rti.getDimensionHandleSet((RegionHandle) region)) {
            RangeBounds bounds = r.rti.getRangeBounds((RegionHandle) region, d);
            seen.append(' ').append(Fmt.value(d)).append("=[").append(bounds.lower).append(',')
                  .append(bounds.upper).append(')');
            found |= same(d, dimension) && bounds.lower == lower && bounds.upper == upper;
         }
         seen.append(';');
      }
      Out.line("INFO " + r.prefix + "ddm.conveyedRegions" + seen);
      check(found, "the sent regions are" + seen + ", expected [" + lower + "," + upper + ") in "
            + Fmt.value(dimension));
      check(((Collection<?>) conveyed).size() == 1, ((Collection<?>) conveyed).size() + " sent regions, expected 1");
   }
}
