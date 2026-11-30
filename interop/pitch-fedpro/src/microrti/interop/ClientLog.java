package microrti.interop;

import java.util.logging.Handler;
import java.util.logging.Level;
import java.util.logging.LogRecord;
import java.util.logging.Logger;

/**
 * What the client library logs (it uses java.util.logging under {@code se.pitch.oss.fedpro}).
 *
 * <ul>
 * <li>Every warning or error becomes one {@code LOG} record on standard output, with the root cause of
 * the exception it carries. The library reports there, and only there, a callback it could not deliver.
 * <li>With tracing on, the finer records go to standard error as {@code TRACE} lines: at level FINER
 * the session layer logs every message it sends and receives (type and sequence number) and every state
 * change.
 * </ul>
 * The default handler of java.util.logging stays in place: stack traces still appear on standard error.
 */
final class ClientLog {
   // java.util.logging keeps loggers weakly: hold the configured one.
   private static Logger logger;
   private static volatile String lastProblem;

   private ClientLog() {
   }

   static synchronized void install(boolean trace) {
      logger = Logger.getLogger("se.pitch.oss.fedpro");
      if (trace) {
         logger.setLevel(Level.FINER);
      }
      Handler handler = new Handler() {
         @Override
         public void publish(LogRecord record) {
            String source = record.getLoggerName();
            source = source == null ? "" : source.substring(source.lastIndexOf('.') + 1);
            String message = Fmt.oneLine(record.getMessage());
            if (record.getLevel().intValue() >= Level.WARNING.intValue()) {
               String cause = rootCause(record.getThrown());
               if (cause != null) {
                  lastProblem = cause;
               }
               Out.line("LOG " + record.getLevel().getName() + " " + source + ": " + message
                     + (cause == null ? "" : " cause=" + Fmt.quote(cause)));
            } else if (record.getLevel().intValue() < Level.INFO.intValue()) {
               System.err.println("TRACE " + record.getLevel().getName() + " " + source + ": " + message);
            }
         }

         @Override
         public void flush() {
            System.err.flush();
         }

         @Override
         public void close() {
            // nothing to release
         }
      };
      handler.setLevel(Level.ALL);
      logger.addHandler(handler);
   }

   /** Root cause of the last warning or error that carried an exception, or null. */
   static String lastProblem() {
      return lastProblem;
   }

   private static String rootCause(Throwable thrown) {
      if (thrown == null) {
         return null;
      }
      Throwable cause = thrown;
      for (int depth = 0; depth < 16 && cause.getCause() != null; depth++) {
         cause = cause.getCause();
      }
      return cause.getClass().getSimpleName() + ": " + Fmt.oneLine(cause.getMessage());
   }
}
