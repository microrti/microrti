package microrti.interop;

/** Command line of the test federate. */
final class Options {

   static final String USAGE = String.join("\n",
         "usage: <rti-host:port> <fom-module-path> <single|pair> [options]",
         "",
         "  single            one federate runs the whole scripted scenario",
         "  pair              two federates in this JVM; B must receive what A sends, values are checked",
         "",
         "options:",
         "  --strict              stop at the first failed step (exit status 1)",
         "  --time                also exercise time management (regulation, constrained, advances)",
         "  --time-steps N        number of time advances in single mode (default 3)",
         "  --sync                also synchronization points (pair: announced to both, label conflicts)",
         "  --mom                 also the management object model: HLAfederate objects and a request",
         "  --mom-ext             more of the management object model: HLAfederation, the other HLAfederate",
         "                        attributes, requests, HLAadjust, HLAservice, exception and service reports",
         "  --ownership           pair mode: ownership management (clause 7)",
         "  --ddm                 pair mode: data distribution management (clause 9)",
         "  --objects             pair mode: more of declaration and object management (clauses 5 and 6)",
         "  --save                federation save and restore (clause 4)",
         "  --burst N             pair mode: A sends N numbered interactions, B must get each exactly once",
         "  --burst-ms MS         pause between two interactions of the burst (default 5)",
         "  --immediate           use the HLA_IMMEDIATE callback model (default HLA_EVOKED)",
         "  --federation NAME     federation execution name (default PitchInterop-<time in ms>)",
         "  --logical-time NAME   create the federation with this time representation, for example",
         "                        HLAinteger64Time (default: not sent, the RTI chooses)",
         "  --protocol P          tcp (default), tls, websocket or websocketsecure",
         "  --settings K=V,...    more client settings, passed as RtiConfiguration additional settings",
         "                        (FedProClient settings carry the prefix 'FedPro.')",
         "  --address-scheme      for a client library that takes the transport from the scheme of the RTI",
         "                        address and its settings as KEY=VALUE lines (MicroRTI for Java): the",
         "                        address becomes tcp://, tls://, ws:// or wss://<host>:<port> after",
         "                        --protocol, the settings FED_TIMEOUT_CONNECT=<--connect-timeout> and",
         "                        those of --settings, one per line",
         "  --evoke-seconds S     how long to evoke callbacks in the evokeCallbacks step (default 2)",
         "  --wait-seconds S      how long to wait for an expected callback (default 10)",
         "  --step-timeout S      time limit of one step before the run is aborted (default 30)",
         "  --connect-timeout S   FedProClient connect.timeout in whole seconds (default 10); with",
         "                        --address-scheme, FED_TIMEOUT_CONNECT",
         "  --trace               log every Federate Protocol message of the client to standard error");

   String address;
   String fomModule;
   boolean pair;
   boolean strict;
   boolean time;
   int timeSteps = 3;
   boolean sync;
   boolean mom;
   boolean momExt;
   boolean ownership;
   boolean ddm;
   boolean objects;
   boolean save;
   int burst;
   int burstMillis = 5;
   boolean immediate;
   String federation = "PitchInterop-" + System.currentTimeMillis();
   String logicalTime;
   String protocol;
   String settings;
   boolean addressScheme;
   double evokeSeconds = 2;
   double waitSeconds = 10;
   double stepTimeout = 30;
   int connectTimeout = 10;
   boolean trace;

   static Options parse(String[] args) {
      if (args.length < 3) {
         throw new IllegalArgumentException("three arguments are required");
      }
      Options options = new Options();
      options.address = args[0];
      options.fomModule = args[1];
      int colon = options.address.lastIndexOf(':');
      // The client library splits the address at the first colon: IPv6 literals cannot be given.
      if (colon <= 0 || colon != options.address.indexOf(':') || !isPort(options.address.substring(colon + 1))) {
         throw new IllegalArgumentException("'" + options.address + "' is not <host>:<port>");
      }
      switch (args[2]) {
         case "single":
            break;
         case "pair":
            options.pair = true;
            break;
         default:
            throw new IllegalArgumentException("unknown mode '" + args[2] + "'");
      }
      for (int i = 3; i < args.length; i++) {
         String option = args[i];
         switch (option) {
            case "--strict":
               options.strict = true;
               break;
            case "--time":
               options.time = true;
               break;
            case "--sync":
               options.sync = true;
               break;
            case "--mom":
               options.mom = true;
               break;
            case "--mom-ext":
               options.momExt = true;
               break;
            case "--ownership":
               options.ownership = true;
               break;
            case "--ddm":
               options.ddm = true;
               break;
            case "--objects":
               options.objects = true;
               break;
            case "--save":
               options.save = true;
               break;
            case "--burst":
               options.burst = (int) number(option, argument(args, ++i, option), 1);
               break;
            case "--burst-ms":
               options.burstMillis = (int) number(option, argument(args, ++i, option), 0);
               break;
            case "--immediate":
               options.immediate = true;
               break;
            case "--trace":
               options.trace = true;
               break;
            case "--time-steps":
               options.timeSteps = (int) number(option, argument(args, ++i, option), 1);
               break;
            case "--federation":
               options.federation = argument(args, ++i, option);
               break;
            case "--logical-time":
               options.logicalTime = argument(args, ++i, option);
               break;
            case "--protocol":
               options.protocol = argument(args, ++i, option);
               break;
            case "--settings":
               options.settings = argument(args, ++i, option);
               break;
            case "--address-scheme":
               options.addressScheme = true;
               break;
            case "--evoke-seconds":
               options.evokeSeconds = number(option, argument(args, ++i, option), 0);
               break;
            case "--wait-seconds":
               options.waitSeconds = number(option, argument(args, ++i, option), 0.1);
               break;
            case "--step-timeout":
               options.stepTimeout = number(option, argument(args, ++i, option), 1);
               break;
            case "--connect-timeout":
               options.connectTimeout = (int) number(option, argument(args, ++i, option), 1);
               break;
            default:
               throw new IllegalArgumentException("unknown option '" + option + "'");
         }
      }
      if (!options.pair && (options.ownership || options.ddm || options.objects || options.burst > 0)) {
         throw new IllegalArgumentException("--ownership, --ddm, --objects and --burst need the pair mode");
      }
      if (options.waitSeconds >= options.stepTimeout || options.connectTimeout >= options.stepTimeout) {
         throw new IllegalArgumentException("--step-timeout must exceed --wait-seconds and --connect-timeout");
      }
      if (options.addressScheme) {
         options.scheme(); // an unknown --protocol is a usage error here, not a failed connect step
      }
      return options;
   }

   /** With --address-scheme: the scheme of the RTI address for the transport named by --protocol. */
   String scheme() {
      if (protocol == null) {
         return "tcp";
      }
      switch (protocol) {
         case "tcp":
            return "tcp";
         case "tls":
            return "tls";
         case "websocket":
            return "ws";
         case "websocketsecure":
            return "wss";
         default:
            throw new IllegalArgumentException("--protocol: unknown transport '" + protocol + "'");
      }
   }

   private static boolean isPort(String text) {
      try {
         int port = Integer.parseInt(text);
         return port > 0 && port < 65536;
      } catch (NumberFormatException e) {
         return false;
      }
   }

   private static String argument(String[] args, int index, String option) {
      if (index >= args.length) {
         throw new IllegalArgumentException(option + " needs a value");
      }
      return args[index];
   }

   private static double number(String option, String text, double minimum) {
      try {
         double value = Double.parseDouble(text);
         if (value >= minimum && value <= 86400) {
            return value;
         }
      } catch (NumberFormatException e) {
         // reported below
      }
      throw new IllegalArgumentException(option + ": '" + text + "' is not a number of at least " + minimum);
   }
}
