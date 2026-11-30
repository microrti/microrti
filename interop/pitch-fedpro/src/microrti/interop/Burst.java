package microrti.interop;

import hla.rti1516_2025.AttributeHandleValueMap;
import hla.rti1516_2025.encoding.HLAinteger32BE;

import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.TimeoutException;

/**
 * A stream of numbered messages from A to B: every interaction and every attribute update must arrive
 * exactly once and in the order sent. Meant to be run through {@code tools/flaky_proxy.py}, which cuts
 * the connections of both federates in the middle of the stream: the sessions must resume (12.13.4.4)
 * without loss and without duplicate, whichever of a call request, a call response, a callback request
 * or a callback response was in flight.
 */
final class Burst extends Group {
   private static final String INTERACTION_TAG = "burst-i-";
   private static final String UPDATE_TAG = "burst-u-";

   private final Federate a;
   private final Federate b;
   private int mark = -1;

   Burst(Scenario scenario, Federate a, Federate b) {
      super(scenario, "burst");
      this.a = a;
      this.b = b;
   }

   void run() {
      int count = options.burst;
      steps.step(a.prefix + "burst.send", count * (options.burstMillis + 50) / 1000.0, () -> {
         Scenario.needJoined(a);
         need(a.instance, "object instance handle");
         int before = b.callbacks.size();
         info(a, "send", "start count=" + count + " pauseMillis=" + options.burstMillis);
         long slowest = 0;
         int slowestIndex = -1;
         long start = System.nanoTime();
         for (int i = 0; i < count; i++) {
            long called = System.nanoTime();
            a.rti.sendInteraction(a.interactionClass, s.parameters(a), tag(INTERACTION_TAG + i));
            AttributeHandleValueMap values = a.rti.getAttributeHandleValueMapFactory().create(1);
            values.put(a.attributeFlavor, encoders.createHLAinteger32BE(i).toByteArray());
            a.rti.updateAttributeValues(a.instance, values, tag(UPDATE_TAG + i));
            long took = System.nanoTime() - called;
            if (took > slowest) {
               slowest = took;
               slowestIndex = i;
            }
            // Callbacks are delivered, and answered, while the stream runs.
            if (i % 10 == 9) {
               s.pump();
            } else if (options.burstMillis > 0) {
               Thread.sleep(options.burstMillis);
            }
         }
         mark = before;
         info(a, "send", "end seconds=" + (System.nanoTime() - start) / 1e9 + " slowestCallMillis="
               + slowest / 1_000_000 + " atIndex=" + slowestIndex);
      });
      step(b, "receiveInteraction", () -> {
         List<String> tags = collect("receiveInteraction", INTERACTION_TAG, count);
         checkSequence("interactions", tags, INTERACTION_TAG, count);
      });
      step(b, "reflectAttributeValues", () -> {
         List<String> tags = collect("reflectAttributeValues", UPDATE_TAG, count);
         checkSequence("attribute updates", tags, UPDATE_TAG, count);
         // The value of each update, decoded: the payload belongs to the message it arrived with.
         int[] index = {0};
         Exception[] problem = {null};
         b.callbacks.find(need(mark, "the stream"), "reflectAttributeValues", e -> {
            String tag = new String((byte[]) e.args[2], StandardCharsets.US_ASCII);
            if (tag.startsWith(UPDATE_TAG) && problem[0] == null) {
               try {
                  HLAinteger32BE value = encoders.createHLAinteger32BE();
                  value.decode(valueOf(e.args[1], b.attributeFlavor));
                  check(tag.equals(UPDATE_TAG + value.getValue()), "the update " + tag + " carries the value "
                        + value.getValue());
                  check(same(e.args[0], b.instance), "reflected on " + Fmt.value(e.args[0]));
                  index[0]++;
               } catch (Exception x) {
                  problem[0] = x;
               }
            }
            return false;
         });
         if (problem[0] != null) {
            throw problem[0];
         }
      });
   }

   /** Waits for {@code count} callbacks whose tag has the prefix, then for whatever else was on its way. */
   private List<String> collect(String callback, String prefix, int count) throws Exception {
      int from = need(mark, "the stream");
      long deadline = System.nanoTime() + (long) (options.waitSeconds * 1e9);
      while (true) {
         List<String> tags = new ArrayList<>();
         b.callbacks.find(from, callback, e -> {
            String tag = new String((byte[]) e.args[2], StandardCharsets.US_ASCII);
            if (tag.startsWith(prefix)) {
               tags.add(tag);
            }
            return false;
         });
         if (tags.size() >= count) {
            if (tags.size() == count) {
               // A duplicate would come after the last message: let everything queued arrive.
               int size = b.callbacks.size();
               flush(b);
               flush(a);
               if (b.callbacks.size() > size + 1) {
                  continue;
               }
            }
            return tags;
         }
         if (System.nanoTime() - deadline > 0) {
            throw new TimeoutException(tags.size() + " of " + count + " " + callback + " callbacks within "
                  + options.waitSeconds + " s" + (tags.isEmpty() ? "" : ", the last one is " + tags.get(tags.size() - 1)));
         }
         s.pump();
      }
   }

   private static void checkSequence(String what, List<String> tags, String prefix, int count)
         throws Steps.CheckFailed {
      List<String> lost = new ArrayList<>();
      List<String> duplicated = new ArrayList<>();
      for (int i = 0; i < count; i++) {
         int seen = 0;
         for (String tag : tags) {
            seen += tag.equals(prefix + i) ? 1 : 0;
         }
         if (seen == 0) {
            lost.add(prefix + i);
         } else if (seen > 1) {
            duplicated.add(prefix + i + " x" + seen);
         }
      }
      check(lost.isEmpty() && duplicated.isEmpty(), what + ": lost " + lost + ", duplicated " + duplicated);
      check(tags.size() == count, tags.size() + " " + what + " received, " + count + " sent");
      for (int i = 0; i < count; i++) {
         check(tags.get(i).equals(prefix + i), what + " out of order: " + tags.get(i) + " at position " + i);
      }
   }
}
