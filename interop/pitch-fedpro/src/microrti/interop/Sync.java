package microrti.interop;

import hla.rti1516_2025.FederateHandleSet;
import hla.rti1516_2025.SynchronizationPointFailureReason;

import java.util.Collection;

/**
 * Synchronization points between two federates (4.14 to 4.18): a point of the whole federation execution
 * with a label conflict and a late second achievement, then a point whose synchronization set is B alone
 * and which B reports as not achieved.
 */
final class Sync extends Group {
   static final String LABEL = "InteropPairReady";
   static final String LABEL_SUBSET = "InteropSubset";

   private final Federate a;
   private final Federate b;

   Sync(Scenario scenario, Federate a, Federate b) {
      super(scenario, "sync");
      this.a = a;
      this.b = b;
   }

   void run() {
      wholeFederation();
      subset();
   }

   private void wholeFederation() {
      byte[] tag = tag("sync-pair");
      int[] markA = {-1};
      int[] markB = {-1};
      step(a, "registerFederationSynchronizationPoint", () -> {
         int beforeA = a.callbacks.size();
         int beforeB = b.callbacks.size();
         a.rti.registerFederationSynchronizationPoint(LABEL, tag);
         markA[0] = beforeA;
         markB[0] = beforeB;
      });
      step(a, "synchronizationPointRegistrationSucceeded", () -> await(a, need(markA[0], "the registration"),
            "synchronizationPointRegistrationSucceeded", e -> LABEL.equals(e.args[0])));
      for (Federate f : new Federate[] {a, b}) {
         step(f, "announceSynchronizationPoint", () -> {
            CallbackLog.Event event = await(f, need(f == a ? markA[0] : markB[0], "the registration"),
                  "announceSynchronizationPoint", e -> LABEL.equals(e.args[0]));
            Scenario.checkBytes("user-supplied tag", tag, (byte[]) event.args[1]);
         });
      }
      step(b, "synchronizationPointRegistrationFailed", () -> {
         need(markA[0], "the registration");
         // Both have been announced the first registration by now (the two steps above).
         int before = b.callbacks.size();
         int beforeA = a.callbacks.size();
         b.rti.registerFederationSynchronizationPoint(LABEL, tag("sync-duplicate"));
         CallbackLog.Event event = await(b, before, "synchronizationPointRegistrationFailed",
               e -> LABEL.equals(e.args[0]));
         check(event.args[1] == SynchronizationPointFailureReason.SYNCHRONIZATION_POINT_LABEL_NOT_UNIQUE,
               "failure reason is " + event.args[1]);
         // 4.15: a failed registration has no other effect.
         flush(a);
         flush(b);
         absent(a, beforeA, "announceSynchronizationPoint", e -> true, "the registration failed");
         absent(b, before, "announceSynchronizationPoint", e -> true, "the registration failed");
      });
      step(a, "synchronizationPointAchieved", () -> {
         need(markA[0], "the registration");
         a.rti.synchronizationPointAchieved(LABEL);
         // 4.18: not before every member of the synchronization set has achieved the point.
         flush(a);
         flush(b);
         absent(a, markA[0], "federationSynchronized", e -> true, "B has not achieved the point");
         absent(b, markB[0], "federationSynchronized", e -> true, "B has not achieved the point");
      });
      step(b, "synchronizationPointAchieved", () -> {
         need(markB[0], "the registration");
         b.rti.synchronizationPointAchieved(LABEL, true);
      });
      for (Federate f : new Federate[] {a, b}) {
         step(f, "federationSynchronized", () -> {
            CallbackLog.Event event = await(f, need(f == a ? markA[0] : markB[0], "the registration"),
                  "federationSynchronized", e -> LABEL.equals(e.args[0]));
            check(((Collection<?>) event.args[1]).isEmpty(), "failed-to-synchronize set is "
                  + Fmt.value(event.args[1]));
         });
      }
   }

   private void subset() {
      byte[] tag = tag("sync-subset");
      int[] markA = {-1};
      int[] markB = {-1};
      step(a, "registerFederationSynchronizationPoint-subset", () -> {
         FederateHandleSet set = a.rti.getFederateHandleSetFactory().create();
         set.add(a.rti.getFederateHandle(b.name));
         int beforeA = a.callbacks.size();
         int beforeB = b.callbacks.size();
         a.rti.registerFederationSynchronizationPoint(LABEL_SUBSET, tag, set);
         await(a, beforeA, "synchronizationPointRegistrationSucceeded", e -> LABEL_SUBSET.equals(e.args[0]));
         markA[0] = beforeA;
         markB[0] = beforeB;
      });
      step(b, "announceSynchronizationPoint-subset", () -> {
         CallbackLog.Event event = await(b, need(markB[0], "the registration"), "announceSynchronizationPoint",
               e -> LABEL_SUBSET.equals(e.args[0]));
         Scenario.checkBytes("user-supplied tag", tag, (byte[]) event.args[1]);
         // 4.14: only the members of the given set are informed.
         flush(a);
         absent(a, markA[0], "announceSynchronizationPoint", e -> true, "A is not in the synchronization set");
      });
      step(b, "synchronizationPointAchieved-unsuccessfully", () -> {
         need(markB[0], "the registration");
         b.rti.synchronizationPointAchieved(LABEL_SUBSET, false);
         CallbackLog.Event event = await(b, markB[0], "federationSynchronized",
               e -> LABEL_SUBSET.equals(e.args[0]));
         checkSet("the failed-to-synchronize set", event.args[1], b.handle);
         flush(a);
         absent(a, markA[0], "federationSynchronized", e -> true, "A is not in the synchronization set");
      });
   }
}
