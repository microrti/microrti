package microrti.interop;

import hla.rti1516_2025.time.HLAfloat64Time;
import hla.rti1516_2025.time.HLAfloat64TimeFactory;
import hla.rti1516_2025.time.HLAinteger64Time;
import hla.rti1516_2025.time.HLAinteger64TimeFactory;
import hla.rti1516_2025.time.LogicalTime;
import hla.rti1516_2025.time.LogicalTimeFactory;
import hla.rti1516_2025.time.LogicalTimeInterval;

/**
 * Whole-number logical times for the two standard time representations, so that the scenario does not
 * depend on which one the federation execution uses.
 */
final class TimeKit {
   private final LogicalTimeFactory<?, ?> factory;

   TimeKit(LogicalTimeFactory<?, ?> factory) {
      if (!(factory instanceof HLAfloat64TimeFactory) && !(factory instanceof HLAinteger64TimeFactory)) {
         throw new IllegalStateException("unsupported logical time representation: "
               + (factory == null ? "none" : factory.getName()));
      }
      this.factory = factory;
   }

   String name() {
      return factory.getName();
   }

   LogicalTime<?, ?> time(long value) {
      if (factory instanceof HLAinteger64TimeFactory) {
         return ((HLAinteger64TimeFactory) factory).makeTime(value);
      }
      return ((HLAfloat64TimeFactory) factory).makeTime((double) value);
   }

   LogicalTimeInterval<?> interval(long value) {
      if (factory instanceof HLAinteger64TimeFactory) {
         return ((HLAinteger64TimeFactory) factory).makeInterval(value);
      }
      return ((HLAfloat64TimeFactory) factory).makeInterval((double) value);
   }

   /** The value of a time the RTI reported; fails when it is not one of the whole numbers used here. */
   static long value(Object time) throws Steps.CheckFailed {
      if (time instanceof HLAinteger64Time) {
         return ((HLAinteger64Time) time).getValue();
      }
      if (time instanceof HLAfloat64Time) {
         double value = ((HLAfloat64Time) time).getValue();
         if (value == Math.rint(value) && Math.abs(value) < 1e15) {
            return (long) value;
         }
      }
      throw new Steps.CheckFailed("unexpected logical time " + Fmt.value(time));
   }
}
