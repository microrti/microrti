package microrti.interop;

/**
 * Runs the scenario step by step and reports each step on one line:
 * {@code STEP <name> OK}, {@code STEP <name> FAIL <exception>: <message>} or
 * {@code STEP <name> SKIP <reason>} (a prerequisite is missing because an earlier step failed).
 *
 * <p>The scenario runs on its own thread; {@link #supervise} watches it from the main thread and ends
 * the run when a step exceeds its time limit, so the harness always terminates on its own.
 */
final class Steps {

   interface Body {
      void run() throws Exception;
   }

   /** Thrown by a step body when something it needs was not produced by an earlier step. */
   static final class Skip extends RuntimeException {
      private static final long serialVersionUID = 1L;

      Skip(String reason) {
         super(reason);
      }
   }

   /** A received value differs from the expected one. */
   static final class CheckFailed extends Exception {
      private static final long serialVersionUID = 1L;

      CheckFailed(String message) {
         super(message);
      }
   }

   /** Unwinds the scenario after the first failure of a strict run. */
   static final class Abort extends RuntimeException {
      private static final long serialVersionUID = 1L;

      Abort() {
         super("strict run stopped at the first failure");
      }
   }

   private final boolean strict;
   private final double stepTimeoutSeconds;
   private final Object lock = new Object();
   private String running;
   private String runningKind;
   private double runningLimitSeconds;
   private long deadlineNanos;
   private boolean timedOut;
   private int ok;
   private int failed;
   private int skipped;

   Steps(boolean strict, double stepTimeoutSeconds) {
      this.strict = strict;
      this.stepTimeoutSeconds = stepTimeoutSeconds;
   }

   /** A scenario step: counted, and fatal for a strict run when it fails. */
   void step(String name, Body body) {
      step(name, 0, body);
   }

   /** A scenario step that is allowed {@code extraSeconds} on top of the normal time limit. */
   void step(String name, double extraSeconds, Body body) {
      if (execute("STEP", name, extraSeconds, body) && strict) {
         throw new Abort();
      }
   }

   /** A best-effort action after a failure: reported as {@code CLEANUP}, never counted, never fatal. */
   void cleanup(String name, Body body) {
      execute("CLEANUP", name, 0, body);
   }

   boolean anyFailure() {
      synchronized (lock) {
         return failed > 0 || skipped > 0;
      }
   }

   String summary() {
      synchronized (lock) {
         return "ok=" + ok + " failed=" + failed + " skipped=" + skipped;
      }
   }

   /** Returns true when the step failed. */
   private boolean execute(String kind, String name, double extraSeconds, Body body) {
      synchronized (lock) {
         parkIfTimedOut();
         running = name;
         runningKind = kind;
         runningLimitSeconds = stepTimeoutSeconds + extraSeconds;
         deadlineNanos = System.nanoTime() + (long) (runningLimitSeconds * 1e9);
      }
      String outcome;
      try {
         body.run();
         outcome = "OK";
      } catch (Skip e) {
         outcome = "SKIP " + Fmt.oneLine(e.getMessage());
      } catch (Exception | LinkageError | AssertionError e) {
         outcome = "FAIL " + e.getClass().getSimpleName() + ": " + Fmt.oneLine(e.getMessage());
      }
      synchronized (lock) {
         parkIfTimedOut();
         running = null;
         Out.line(kind + " " + name + " " + outcome);
         if (kind.equals("STEP")) {
            if (outcome.equals("OK")) {
               ok++;
            } else if (outcome.startsWith("SKIP")) {
               skipped++;
            } else {
               failed++;
            }
         }
         return outcome.startsWith("FAIL");
      }
   }

   /** After a time-out the supervisor owns the output: the scenario thread must not report any more. */
   private void parkIfTimedOut() {
      while (timedOut) {
         try {
            lock.wait();
         } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
            throw new Abort();
         }
      }
   }

   /**
    * Waits for the scenario thread. Returns false when a step did not complete within its time limit;
    * that step is then reported as failed and the scenario thread is abandoned.
    */
   boolean supervise(Thread scenario) throws InterruptedException {
      while (scenario.isAlive()) {
         scenario.join(100);
         synchronized (lock) {
            if (running != null && System.nanoTime() - deadlineNanos > 0) {
               timedOut = true;
               if (runningKind.equals("STEP")) {
                  failed++;
               }
               Out.line(runningKind + " " + running + " FAIL TimeoutException: not completed within "
                     + runningLimitSeconds + " s");
               return false;
            }
         }
      }
      return true;
   }
}
