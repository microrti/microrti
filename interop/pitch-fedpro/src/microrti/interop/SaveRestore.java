package microrti.interop;

import hla.rti1516_2025.AttributeHandleValueMap;
import hla.rti1516_2025.FederateHandleSaveStatusPair;
import hla.rti1516_2025.FederateRestoreStatus;
import hla.rti1516_2025.ObjectInstanceHandle;
import hla.rti1516_2025.RestoreStatus;
import hla.rti1516_2025.SaveStatus;
import hla.rti1516_2025.exceptions.ObjectInstanceNotKnown;
import hla.rti1516_2025.exceptions.RestoreInProgress;
import hla.rti1516_2025.exceptions.SaveInProgress;

import java.util.Arrays;
import java.util.List;

/**
 * Federation save and restore (4.19 to 4.34). The federation execution is saved, then changed (the
 * object instance of the base scenario is deleted, another one is registered under a name reserved before
 * the save), then restored. Afterwards the state of before the save must be observable again: the
 * deleted instance exists and is owned by its federate, the other federate still knows it (an update is
 * reflected without a new discovery), the later instance is gone and its name is reserved and free.
 */
final class SaveRestore extends Group {
   static final String LABEL = "interop-save";
   static final String RESERVED_NAME = "InteropSavedName";

   private final List<Federate> all;
   /** Registered the object instance of the base scenario. */
   private final Federate owner;
   /** The other federate in pair mode, else null. */
   private final Federate other;
   private final Federate requester;
   private boolean reserved;
   private boolean saved;
   private boolean changed;
   private boolean restored;
   private final int[] saveMark;
   private final int[] restoreMark;
   private final byte[] value;

   SaveRestore(Scenario scenario, Federate owner, Federate other) {
      super(scenario, "save");
      this.owner = owner;
      this.other = other;
      all = other == null ? Arrays.asList(owner) : Arrays.asList(owner, other);
      requester = other == null ? owner : other;
      saveMark = new int[all.size()];
      restoreMark = new int[all.size()];
      Arrays.fill(saveMark, -1);
      Arrays.fill(restoreMark, -1);
      value = encoders.createHLAinteger32BE(104).toByteArray();
   }

   void run() {
      save();
      change();
      restore();
      state();
   }

   private void save() {
      step(owner, "reserveObjectInstanceName", () -> {
         int before = owner.callbacks.size();
         owner.rti.reserveObjectInstanceName(RESERVED_NAME);
         await(owner, before, "objectInstanceNameReservationSucceeded", e -> RESERVED_NAME.equals(e.args[0]));
         reserved = true;
      });
      step(owner, "requestFederationSave", () -> {
         need(owner.instance, "object instance handle");
         int[] before = marks();
         owner.rti.requestFederationSave(LABEL);
         System.arraycopy(before, 0, saveMark, 0, before.length);
      });
      for (Federate f : all) {
         step(f, "initiateFederateSave", () -> await(f, need(saveMark[all.indexOf(f)], "the save request"),
               "initiateFederateSave", e -> e.args.length == 1 && LABEL.equals(e.args[0])));
      }
      step(owner, "saveInProgress", () -> {
         need(saveMark[0], "the save request");
         try {
            owner.rti.registerObjectInstance(owner.objectClass);
            throw new Steps.CheckFailed("an object instance was registered while the federate is instructed to save");
         } catch (SaveInProgress e) {
            // expected (4.21, 6.8)
         }
      });
      for (Federate f : all) {
         step(f, "federateSaveBegun", () -> {
            need(saveMark[0], "the save request");
            f.rti.federateSaveBegun();
         });
      }
      step(owner, "federationSaveStatusResponse", () -> {
         need(saveMark[0], "the save request");
         int before = owner.callbacks.size();
         owner.rti.queryFederationSaveStatus();
         CallbackLog.Event event = await(owner, before, "federationSaveStatusResponse", e -> true);
         FederateHandleSaveStatusPair[] response = (FederateHandleSaveStatusPair[]) event.args[0];
         StringBuilder text = new StringBuilder();
         for (FederateHandleSaveStatusPair pair : response) {
            text.append(' ').append(Fmt.value(pair.handle)).append('=').append(pair.status);
         }
         info(owner, "federationSaveStatusResponse", "status=" + text.toString().trim());
         check(response.length == all.size(), response.length + " federates in the response, expected " + all.size());
         for (Federate f : all) {
            SaveStatus status = null;
            for (FederateHandleSaveStatusPair pair : response) {
               status = same(pair.handle, f.handle) ? pair.status : status;
            }
            check(status == SaveStatus.FEDERATE_SAVING, "save status of " + f.name + " is " + status
                  + " after Federate Save Begun");
         }
      });
      for (Federate f : all) {
         step(f, "federateSaveComplete", () -> {
            need(saveMark[0], "the save request");
            if (f != all.get(0)) {
               // 4.25: not before the last federate has completed its save.
               for (Federate g : all) {
                  flush(g);
                  absent(g, saveMark[all.indexOf(g)], "federationSaved", e -> true, f.name + " is still saving");
               }
            }
            f.rti.federateSaveComplete();
         });
      }
      for (Federate f : all) {
         step(f, "federationSaved", () -> {
            await(f, need(saveMark[all.indexOf(f)], "the save request"), "federationSaved", e -> true);
            saved = true;
         });
      }
   }

   /** Changes after the save, which the restore must undo. */
   private void change() {
      ObjectInstanceHandle[] later = {null};
      step(owner, "changeAfterSave", () -> {
         Scenario.skipUnless(saved && reserved, "the federation execution was not saved");
         int before = other == null ? -1 : other.callbacks.size();
         later[0] = owner.rti.registerObjectInstance(owner.objectClass, RESERVED_NAME);
         owner.rti.deleteObjectInstance(owner.instance, tag("save-delete"));
         try {
            owner.rti.getObjectInstanceName(owner.instance);
            throw new Steps.CheckFailed("the deleted object instance still has a name");
         } catch (ObjectInstanceNotKnown e) {
            // expected
         }
         if (other != null) {
            await(other, before, "discoverObjectInstance", e -> same(e.args[0], later[0]));
            await(other, before, "removeObjectInstance", e -> same(e.args[0], owner.instance));
         }
         changed = true;
      });
   }

   private void restore() {
      step(requester, "requestFederationRestoreFailed", () -> {
         Scenario.skipUnless(saved, "the federation execution was not saved");
         int before = requester.callbacks.size();
         requester.rti.requestFederationRestore("interop-no-such-save");
         await(requester, before, "requestFederationRestoreFailed", e -> "interop-no-such-save".equals(e.args[0]));
      });
      step(requester, "requestFederationRestore", () -> {
         Scenario.skipUnless(saved, "the federation execution was not saved");
         int[] before = marks();
         requester.rti.requestFederationRestore(LABEL);
         System.arraycopy(before, 0, restoreMark, 0, before.length);
      });
      step(requester, "requestFederationRestoreSucceeded", () -> await(requester,
            need(restoreMark[all.indexOf(requester)], "the restore request"), "requestFederationRestoreSucceeded",
            e -> LABEL.equals(e.args[0])));
      for (Federate f : all) {
         step(f, "federationRestoreBegun", () -> await(f, need(restoreMark[all.indexOf(f)], "the restore request"),
               "federationRestoreBegun", e -> true));
      }
      for (Federate f : all) {
         step(f, "initiateFederateRestore", () -> {
            CallbackLog.Event event = await(f, need(restoreMark[all.indexOf(f)], "the restore request"),
                  "initiateFederateRestore", e -> true);
            check(LABEL.equals(event.args[0]), "label is " + Fmt.value(event.args[0]));
            check(f.name.equals(event.args[1]), "federate name is " + Fmt.value(event.args[1]));
            check(same(event.args[2], f.handle), "post-restore federate handle is " + Fmt.value(event.args[2])
                  + ", the federate had " + Fmt.value(f.handle) + " at the save");
         });
      }
      step(owner, "restoreInProgress", () -> {
         need(restoreMark[0], "the restore request");
         try {
            owner.rti.registerObjectInstance(owner.objectClass);
            throw new Steps.CheckFailed("an object instance was registered during the restore");
         } catch (RestoreInProgress e) {
            // expected (4.30, 6.8)
         }
      });
      step(requester, "federationRestoreStatusResponse", () -> {
         need(restoreMark[0], "the restore request");
         int before = requester.callbacks.size();
         requester.rti.queryFederationRestoreStatus();
         CallbackLog.Event event = await(requester, before, "federationRestoreStatusResponse", e -> true);
         FederateRestoreStatus[] response = (FederateRestoreStatus[]) event.args[0];
         StringBuilder text = new StringBuilder();
         for (FederateRestoreStatus status : response) {
            text.append(' ').append(Fmt.value(status.preRestoreHandle)).append("->")
                  .append(Fmt.value(status.postRestoreHandle)).append('=').append(status.status);
         }
         info(requester, "federationRestoreStatusResponse", "status=" + text.toString().trim());
         check(response.length == all.size(), response.length + " federates in the response, expected " + all.size());
         for (Federate f : all) {
            RestoreStatus status = null;
            for (FederateRestoreStatus one : response) {
               if (same(one.preRestoreHandle, f.handle)) {
                  status = one.status;
                  check(same(one.postRestoreHandle, f.handle), "post-restore handle of " + f.name + " is "
                        + Fmt.value(one.postRestoreHandle));
               }
            }
            check(status == RestoreStatus.FEDERATE_RESTORING, "restore status of " + f.name + " is " + status
                  + " after Initiate Federate Restore");
         }
      });
      for (Federate f : all) {
         step(f, "federateRestoreComplete", () -> {
            need(restoreMark[0], "the restore request");
            f.rti.federateRestoreComplete();
         });
      }
      for (Federate f : all) {
         step(f, "federationRestored", () -> {
            await(f, need(restoreMark[all.indexOf(f)], "the restore request"), "federationRestored", e -> true);
            restored = true;
         });
      }
   }

   /** The state of before the save is back. */
   private void state() {
      step(owner, "restoredState", () -> {
         Scenario.skipUnless(restored && changed, "the federation execution was not restored");
         // The instance deleted after the save exists again, under its name, owned by its federate.
         check(same(owner.rti.getObjectInstanceHandle(owner.instanceName), owner.instance),
               "the name " + owner.instanceName + " designates another object instance");
         check(owner.instanceName.equals(owner.rti.getObjectInstanceName(owner.instance)), "the instance has the name "
               + owner.rti.getObjectInstanceName(owner.instance));
         check(owner.rti.isAttributeOwnedByFederate(owner.instance, owner.attributeFlavor),
               "the federate does not own the attribute it owned at the save");
         check(same(owner.rti.getKnownObjectClassHandle(owner.instance), owner.objectClass),
               "the known class of the instance changed");
         // The instance registered after the save is gone.
         try {
            ObjectInstanceHandle ghost = owner.rti.getObjectInstanceHandle(RESERVED_NAME);
            throw new Steps.CheckFailed("the instance registered after the save still exists: " + Fmt.value(ghost));
         } catch (ObjectInstanceNotKnown e) {
            // expected
         }
      });
      step(owner, "restoredNameReservation", () -> {
         Scenario.skipUnless(restored && changed, "the federation execution was not restored");
         // The name was reserved and unused at the save: it can be used once more, and only once.
         int before = other == null ? -1 : other.callbacks.size();
         ObjectInstanceHandle again = owner.rti.registerObjectInstance(owner.objectClass, RESERVED_NAME);
         check(RESERVED_NAME.equals(owner.rti.getObjectInstanceName(again)), "the instance has the name "
               + owner.rti.getObjectInstanceName(again));
         if (other != null) {
            CallbackLog.Event event = await(other, before, "discoverObjectInstance", e -> same(e.args[0], again));
            check(RESERVED_NAME.equals(event.args[2]), "discovered under the name " + Fmt.value(event.args[2]));
         }
         owner.rti.deleteObjectInstance(again, tag("save-cleanup"));
      });
      if (other != null) {
         step(other, "reflectAttributeValues-afterRestore", () -> {
            Scenario.skipUnless(restored && changed, "the federation execution was not restored");
            int before = other.callbacks.size();
            AttributeHandleValueMap values = owner.rti.getAttributeHandleValueMapFactory().create(1);
            values.put(owner.attributeFlavor, value);
            owner.rti.updateAttributeValues(owner.instance, values, tag("save-after"));
            CallbackLog.Event event = await(other, before, "reflectAttributeValues",
                  e -> Arrays.equals(tag("save-after"), (byte[]) e.args[2]));
            check(same(event.args[0], other.instance), "reflected on " + Fmt.value(event.args[0]));
            Scenario.checkBytes("attribute Flavor", value, valueOf(event.args[1], other.attributeFlavor));
            check(same(event.args[4], owner.handle), "producing federate is " + Fmt.value(event.args[4]));
            // The subscriber knew the instance at the save: it is not discovered a second time.
            absent(other, restoreMark[all.indexOf(other)], "discoverObjectInstance",
                  e -> same(e.args[0], other.instance), "the instance was known at the save");
         });
      }
   }

   private int[] marks() {
      int[] marks = new int[all.size()];
      for (int i = 0; i < marks.length; i++) {
         marks[i] = all.get(i).callbacks.size();
      }
      return marks;
   }
}
