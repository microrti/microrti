package microrti.interop;

/**
 * The single writer of the machine-readable output (standard output, one record per line).
 *
 * <p>Record kinds: {@code STEP}, {@code CALLBACK}, {@code INFO}, {@code CLEANUP} and the final
 * {@code RESULT}. Nothing is written after the result line, whatever other threads still do.
 */
final class Out {
   private static boolean closed;

   private Out() {
   }

   static synchronized void line(String record) {
      if (!closed) {
         System.out.println(record);
      }
   }

   /** Writes the last record and silences every later one. */
   static synchronized void last(String record) {
      line(record);
      System.out.flush();
      closed = true;
   }
}
