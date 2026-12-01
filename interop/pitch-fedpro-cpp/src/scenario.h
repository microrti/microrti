#pragma once

#include "harness.h"

#include <RTI/RTIambassadorFactory.h>

namespace interop
{
   class Scenario
   {
   public:
      Scenario(const Options & options, Steps & steps);

      void run();

   private:
      Federate & federate(const std::string & tag, const std::string & name);
      static void needJoined(Federate & f);

      void single();
      void pair();
      void chat();
      void cleanup();

      void connect(Federate & f);
      void listFederationExecutions(Federate & f);
      void create(Federate & f);
      void createFederationExecution(Federate & f);
      void join(Federate & f);
      void handles(Federate & f);
      void publishObjectClass(Federate & f);
      void subscribeObjectClass(Federate & f);
      void publishInteractionClass(Federate & f);
      void subscribeInteractionClass(Federate & f);
      void registerObjectInstance(Federate & f);
      void update(Federate & f);
      void send(Federate & f);
      void evoke();
      void resign(Federate & f);
      void destroyFederationExecution(Federate & f);
      void disconnect(Federate & f);

      hla::ParameterHandleValueMap parameters(Federate & f);
      void checkReflected(
            Federate & receiver,
            size_t from,
            Federate & owner,
            const hla::AttributeHandle & attribute,
            const std::string & name,
            const Bytes & expected,
            const Bytes & tag);
      void checkParameters(Federate & receiver, const Event & event);

      void enableTimeRegulation(Federate & f);
      void enableTimeConstrained(Federate & f);
      void advance(Federate & f, double by, const std::string & suffix);
      void queryLogicalTime(Federate & f);
      void timestampedExchange(Federate & a, Federate & b);

      void synchronizeAlone(Federate & f);
      void synchronize(Federate & a, Federate & b);
      void ownership(Federate & a, Federate & b);
      void mom(Federate & observer, Federate & subject);

      const Options & _options;
      Steps & _steps;
      TimeKit _kit;
      std::vector<std::unique_ptr<Federate>> _federates;
      Bytes _cups;
      Bytes _flavor;
      Bytes _temperature;
      Bytes _accuracy;
      Bytes _timeliness;
   };
}
