package microrti.interop;

import hla.rti1516_2025.AttributeHandle;
import hla.rti1516_2025.AttributeHandleSet;
import hla.rti1516_2025.encoding.EncoderFactory;

import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Collection;
import java.util.Map;
import java.util.TreeSet;
import java.util.function.Predicate;

/**
 * A group of optional steps of the scenario (one command line option each). The step names of a group
 * carry its short name: {@code A.own.confirmDivestiture}.
 */
abstract class Group {
   final Scenario s;
   final Steps steps;
   final Options options;
   final EncoderFactory encoders;
   private final String name;

   Group(Scenario scenario, String name) {
      this.s = scenario;
      this.steps = scenario.steps;
      this.options = scenario.options;
      this.encoders = scenario.encoders;
      this.name = name;
   }

   /** A step of one federate, which must be joined. */
   void step(Federate f, String step, Steps.Body body) {
      steps.step(f.prefix + name + "." + step, () -> {
         Scenario.needJoined(f);
         body.run();
      });
   }

   /** A step that looks at several federates. */
   void step(String step, Steps.Body body) {
      steps.step(name + "." + step, body);
   }

   void info(Federate f, String step, String text) {
      Out.line("INFO " + f.prefix + name + "." + step + " " + text);
   }

   static byte[] tag(String text) {
      return text.getBytes(StandardCharsets.US_ASCII);
   }

   static <T> T need(T value, String what) {
      return Scenario.need(value, what);
   }

   static void check(boolean condition, String message) throws Steps.CheckFailed {
      Scenario.check(condition, message);
   }

   /** A position in the callback log of a federate that was never set: the step that sets it failed. */
   static int need(int mark, String what) {
      Scenario.skipUnless(mark >= 0, what + " failed");
      return mark;
   }

   static AttributeHandleSet set(Federate f, AttributeHandle... attributes) throws Exception {
      AttributeHandleSet set = f.rti.getAttributeHandleSetFactory().create();
      for (AttributeHandle attribute : attributes) {
         set.add(need(attribute, "attribute handle"));
      }
      return set;
   }

   /** Two handles are the same when their encoded forms are, also when two federates obtained them. */
   static boolean same(Object left, Object right) {
      return left != null && right != null && Arrays.equals(Fmt.handleBytes(left), Fmt.handleBytes(right));
   }

   /** The encoded forms of a collection of handles, as a sorted set of hexadecimal texts. */
   static TreeSet<String> hex(Collection<?> handles) {
      TreeSet<String> set = new TreeSet<>();
      for (Object handle : handles) {
         set.add(Fmt.hex(Fmt.handleBytes(handle)));
      }
      return set;
   }

   static TreeSet<String> hex(Object... handles) {
      return hex(Arrays.asList(handles));
   }

   /** Whether a handle set received in a callback holds exactly these handles. */
   static boolean holds(Object set, Object... handles) {
      return set instanceof Collection && hex((Collection<?>) set).equals(hex(handles));
   }

   static void checkSet(String what, Object set, Object... handles) throws Steps.CheckFailed {
      check(holds(set, handles), what + " is " + Fmt.value(set) + ", expected " + Fmt.value(Arrays.asList(handles)));
   }

   /** The value of a handle-keyed map entry, whichever federate the key handle came from. */
   static byte[] valueOf(Object map, Object handle) {
      for (Map.Entry<?, ?> entry : ((Map<?, ?>) map).entrySet()) {
         if (same(entry.getKey(), handle)) {
            return (byte[]) entry.getValue();
         }
      }
      return null;
   }

   CallbackLog.Event await(Federate f, int from, String callback, Predicate<CallbackLog.Event> test)
         throws Exception {
      return s.await(f, from, callback, test);
   }

   /**
    * Fails when the federate has received a matching callback at or after {@code from}. Only meaningful
    * after a later callback of the same federate was awaited (a witness): the RTI queues the callbacks of
    * one federate in the order in which it produces them.
    */
   void absent(Federate f, int from, String callback, Predicate<CallbackLog.Event> test, String what)
         throws Steps.CheckFailed {
      check(f.callbacks.find(from, callback, test) == null, what + ": " + f.label + " received " + callback);
   }

   /**
    * A round trip that ends in a callback: whatever the RTI had queued for this federate before the call
    * has been delivered when this returns.
    */
   void flush(Federate f) throws Exception {
      int mark = f.callbacks.size();
      f.rti.listFederationExecutions();
      await(f, mark, "reportFederationExecutions", e -> true);
   }
}
