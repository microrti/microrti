// Test federate for a Federate Protocol client library with the HLA 4 C++ API: the third-party one, or
// MicroRTI for C++ with --address-scheme.
//
//   interop-federate <rti-host:port> <fom-module-path> <single|pair|chat> [options]
//
// See ../README.md for the options, the output format and the exit status.
#include "scenario.h"

#include <chrono>
#include <cstdlib>
#include <iostream>
#include <stdexcept>

namespace
{
   const char * const USAGE =
         "usage: interop-federate <rti-host:port> <fom-module-path> <single|pair|chat> [options]\n"
         "  --strict              stop at the first failed step\n"
         "  --time                time management (clause 8)\n"
         "  --time-steps N        advances in single mode (default 3)\n"
         "  --sync                synchronization points\n"
         "  --ownership           pair mode: ownership management (clause 7)\n"
         "  --mom                 management object model (clause 11)\n"
         "  --immediate           callback model HLA_IMMEDIATE (default HLA_EVOKED)\n"
         "  --federation NAME     federation execution name\n"
         "  --logical-time NAME   HLAfloat64Time (default), HLAinteger64Time, or `default` for the\n"
         "                        default argument of the API\n"
         "  --protocol P          tcp (default), tls, websocket, websocketsecure\n"
         "  --settings K=V,...    more settings for the connect call\n"
         "  --address-scheme      for a client library that takes the transport from the scheme of the RTI\n"
         "                        address and its settings as KEY=VALUE lines (MicroRTI for C++): the address\n"
         "                        becomes tcp://, tls://, ws:// or wss://<host>:<port> after --protocol, the\n"
         "                        settings FED_TIMEOUT_CONNECT=<--connect-timeout> and those of --settings,\n"
         "                        one per line; the address `embedded:` (the RTI inside the process) stays\n"
         "  --evoke-seconds S     length of the evokeCallbacks step (default 1)\n"
         "  --wait-seconds S      how long to wait for an expected callback (default 10)\n"
         "  --step-timeout S      limit for one step, then the run is abandoned (default 30)\n"
         "  --connect-timeout S   connect.timeout of the client library (default 10); with\n"
         "                        --address-scheme, FED_TIMEOUT_CONNECT\n"
         "  --trace               log of the client library at level trace (nothing with --address-scheme)\n"
         "  chat mode: --name NAME (default cpp), --peer NAME, --say TEXT, --expect TEXT\n";

   [[noreturn]] void usage(const std::string & problem)
   {
      std::cerr << "error: " << problem << "\n" << USAGE;
      std::exit(2);
   }

   interop::Options parse(int argc, char * argv[])
   {
      interop::Options options;
      if (argc < 4) {
         usage("three arguments are required");
      }
      options.address = argv[1];
      options.fom = argv[2];
      options.mode = argv[3];
      if (options.mode != "single" && options.mode != "pair" && options.mode != "chat") {
         usage("unknown mode '" + options.mode + "'");
      }
      for (int i = 4; i < argc; ++i) {
         std::string option = argv[i];
         auto value = [&]() -> std::string {
            if (i + 1 >= argc) {
               usage(option + " needs a value");
            }
            return argv[++i];
         };
         auto real = [&]() -> double {
            std::string text = value();
            try {
               size_t used = 0;
               double parsed = std::stod(text, &used);
               if (used != text.size() || parsed < 0) {
                  throw std::invalid_argument(text);
               }
               return parsed;
            } catch (const std::exception &) {
               usage(option + ": '" + text + "' is not a number");
            }
         };
         if (option == "--strict") {
            options.strict = true;
         } else if (option == "--time") {
            options.time = true;
         } else if (option == "--time-steps") {
            options.timeSteps = static_cast<int>(real());
         } else if (option == "--sync") {
            options.sync = true;
         } else if (option == "--ownership") {
            options.ownership = true;
         } else if (option == "--mom") {
            options.mom = true;
         } else if (option == "--immediate") {
            options.immediate = true;
         } else if (option == "--trace") {
            options.trace = true;
         } else if (option == "--federation") {
            options.federation = value();
         } else if (option == "--logical-time") {
            options.logicalTime = value();
         } else if (option == "--protocol") {
            options.protocol = value();
         } else if (option == "--settings") {
            options.settings = value();
         } else if (option == "--address-scheme") {
            options.addressScheme = true;
         } else if (option == "--evoke-seconds") {
            options.evokeSeconds = real();
         } else if (option == "--wait-seconds") {
            options.waitSeconds = real();
         } else if (option == "--step-timeout") {
            options.stepTimeout = real();
         } else if (option == "--connect-timeout") {
            options.connectTimeout = static_cast<int>(real());
         } else if (option == "--name") {
            options.name = value();
         } else if (option == "--peer") {
            options.peer = value();
         } else if (option == "--say") {
            options.say = value();
         } else if (option == "--expect") {
            options.expect = value();
         } else {
            usage("unknown option '" + option + "'");
         }
      }
      if (options.mode == "chat" && (options.peer.empty() || options.federation.empty())) {
         usage("chat mode needs --federation and --peer");
      }
      if (options.addressScheme && options.scheme().empty()) {
         usage("--protocol: unknown transport '" + options.protocol + "'");
      }
      if (options.mode != "pair" && options.ownership) {
         usage("--ownership needs two federates: use pair mode");
      }
      if (options.federation.empty()) {
         auto now = std::chrono::system_clock::now().time_since_epoch();
         options.federation =
               "PitchCppInterop-" + std::to_string(std::chrono::duration_cast<std::chrono::milliseconds>(now).count());
      }
      return options;
   }
}

int main(int argc, char * argv[])
{
   interop::Options options = parse(argc, argv);
   interop::separateOutput();
   interop::Steps steps(options.strict, options.stepTimeout);
   try {
      interop::Scenario scenario(options, steps);
      scenario.run();
   } catch (const rti1516_2025::Exception & e) {
      std::cerr << "error: " << interop::narrow(e.name()) << ": " << interop::narrow(e.what()) << "\n";
      return 2;
   } catch (const std::exception & e) {
      std::cerr << "error: " << e.what() << "\n";
      return 2;
   }
   steps.result();
   return steps.exitStatus();
}
