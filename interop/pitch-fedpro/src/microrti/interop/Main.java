package microrti.interop;

import hla.rti1516_2025.RtiFactory;
import hla.rti1516_2025.RtiFactoryFactory;

/**
 * Test federate that drives an HLA 4 client library found through the standard {@link RtiFactoryFactory} (the
 * third-party Pitch FedProClient, or MicroRTI for Java with {@code --address-scheme}) against an RTI that
 * speaks the Federate Protocol.
 *
 * <p>Exit status: 0 all steps passed, 1 at least one step failed or was skipped, 2 usage or set-up error,
 * 3 a step did not complete within its time limit and the run was aborted.
 */
public final class Main {
   private Main() {
   }

   public static void main(String[] args) throws InterruptedException {
      Options options;
      try {
         options = Options.parse(args);
      } catch (IllegalArgumentException e) {
         System.err.println("error: " + e.getMessage());
         System.err.println(Options.USAGE);
         System.exit(2);
         return;
      }
      ClientLog.install(options.trace);
      Steps steps = new Steps(options.strict, options.stepTimeout);
      Scenario scenario;
      try {
         RtiFactory factory = RtiFactoryFactory.getRtiFactory();
         Out.line("INFO client name=" + Fmt.quote(factory.rtiName()) + " version=" + Fmt.quote(factory.rtiVersion())
               + " java=" + Fmt.quote(System.getProperty("java.version")));
         scenario = new Scenario(options, steps, factory);
      } catch (Exception | LinkageError e) {
         System.err.println("error: the HLA 4 client library could not be loaded: " + e);
         System.exit(2);
         return;
      }
      Out.line("INFO run mode=" + (options.pair ? "pair" : "single") + " rti=" + Fmt.quote(options.address)
            + " federation=" + Fmt.quote(options.federation) + " strict=" + options.strict
            + " callbackModel=" + (options.immediate ? "HLA_IMMEDIATE" : "HLA_EVOKED")
            + " time=" + options.time);

      Thread thread = new Thread(scenario::run, "scenario");
      thread.setDaemon(true);
      thread.start();
      boolean completed = steps.supervise(thread);
      Throwable crash = scenario.crash();
      if (crash != null) {
         crash.printStackTrace();
         Out.last("RESULT FAIL " + steps.summary() + " aborted=" + Fmt.quote(crash.toString()));
         System.exit(2);
      }
      boolean pass = completed && !steps.anyFailure();
      Out.last("RESULT " + (pass ? "PASS" : "FAIL") + " " + steps.summary() + (completed ? "" : " aborted=timeout"));
      System.exit(pass ? 0 : completed ? 1 : 3);
   }
}
