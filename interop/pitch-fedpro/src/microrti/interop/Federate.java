package microrti.interop;

import hla.rti1516_2025.AttributeHandle;
import hla.rti1516_2025.FederateHandle;
import hla.rti1516_2025.InteractionClassHandle;
import hla.rti1516_2025.ObjectClassHandle;
import hla.rti1516_2025.ObjectInstanceHandle;
import hla.rti1516_2025.ParameterHandle;
import hla.rti1516_2025.RTIambassador;

/** One federate of the scenario: its RTI ambassador, its callback log and what it has learnt so far. */
final class Federate {
   /** Empty in single mode, "A" or "B" in pair mode. */
   final String label;
   /** Prefix of the step names of this federate ("" or "A."). */
   final String prefix;
   final String name;
   final RTIambassador rti;
   final CallbackLog callbacks;

   /** Connect was attempted and may have left a Federate Protocol session behind. */
   boolean sessionPossible;
   boolean connected;
   boolean joined;

   FederateHandle handle;
   ObjectClassHandle objectClass;
   AttributeHandle attributeCups;
   AttributeHandle attributeFlavor;
   InteractionClassHandle interactionClass;
   ParameterHandle parameterTemperature;
   ParameterHandle parameterAccuracy;
   ParameterHandle parameterTimeliness;
   ObjectInstanceHandle instance;
   String instanceName;

   TimeKit time;
   /** Current logical time, known once time regulation or time constrained is enabled. */
   Long now;

   Federate(String label, String name, RTIambassador rti) {
      this.label = label;
      this.prefix = label.isEmpty() ? "" : label + ".";
      this.name = name;
      this.rti = rti;
      this.callbacks = new CallbackLog(label);
   }
}
