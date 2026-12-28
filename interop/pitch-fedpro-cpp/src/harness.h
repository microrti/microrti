// Plumbing of the test federate: output lines, steps, the callback log. Standard HLA 4 C++ API only.
#pragma once

#include <RTI/NullFederateAmbassador.h>
#include <RTI/RTI1516.h>
#include <RTI/encoding/BasicDataElements.h>
#include <RTI/encoding/HLAfixedRecord.h>
#include <RTI/encoding/HLAvariableArray.h>
#include <RTI/time/HLAfloat64Interval.h>
#include <RTI/time/HLAfloat64Time.h>
#include <RTI/time/HLAinteger64Interval.h>
#include <RTI/time/HLAinteger64Time.h>

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <thread>
#include <utility>
#include <vector>

namespace interop
{
   namespace hla = rti1516_2025;
   using Bytes = std::string;

   // ---------------------------------------------------------------------------------------------
   // Text
   // ---------------------------------------------------------------------------------------------

   std::string narrow(const std::wstring & text);
   std::wstring widen(const std::string & text);
   std::string hex(const Bytes & bytes);
   std::string quote(const std::string & text);
   std::string number(double value);

   inline Bytes bytesOf(const hla::VariableLengthData & data)
   {
      return data.size() == 0 ? Bytes() : Bytes(static_cast<const char *>(data.data()), data.size());
   }

   inline hla::VariableLengthData dataOf(const Bytes & bytes)
   {
      return hla::VariableLengthData(bytes.data(), bytes.size());
   }

   template<typename Handle>
   Bytes handleBytes(const Handle & handle)
   {
      return handle.isValid() ? bytesOf(handle.encode()) : Bytes();
   }

   /** One line on the standard output, whole and flushed, whatever the thread. */
   void line(const std::string & text);

   /** Call once, first: keeps the log of the client library out of the standard output. */
   void separateOutput();

   // ---------------------------------------------------------------------------------------------
   // Options
   // ---------------------------------------------------------------------------------------------

   struct Options
   {
      std::string address;
      std::string fom;
      std::string mode;
      bool strict = false;
      bool time = false;
      int timeSteps = 3;
      bool sync = false;
      bool ownership = false;
      bool mom = false;
      bool immediate = false;
      bool trace = false;
      std::string federation;
      /** Name of the logical time implementation; "default" passes the default argument of the API. */
      std::string logicalTime = "HLAfloat64Time";
      std::string protocol = "tcp";
      std::string settings;
      /** For a client library that takes the transport from the scheme of the RTI address: see scheme(). */
      bool addressScheme = false;
      double evokeSeconds = 1;
      double waitSeconds = 10;
      double stepTimeout = 30;
      int connectTimeout = 10;
      // chat mode
      std::string name = "cpp";
      std::string peer;
      std::string say = "hello from the C++ federate";
      std::string expect;

      bool integerTime() const { return logicalTime == "HLAinteger64Time"; }

      /** The RTI inside the process, which has no host, port or transport (with addressScheme only). */
      bool embedded() const { return address == "embedded:"; }

      /** The scheme of the RTI address for the transport `protocol` names; empty: there is none. */
      std::string scheme() const
      {
         return protocol == "tcp" || protocol == "tls" ? protocol
                : protocol == "websocket"              ? "ws"
                : protocol == "websocketsecure"        ? "wss"
                                                       : "";
      }
   };

   // ---------------------------------------------------------------------------------------------
   // Steps
   // ---------------------------------------------------------------------------------------------

   /** A precondition of the step failed earlier. */
   struct Skip
   {
      std::string reason;
   };

   /** A value differs from what was sent or from what the RTI answered elsewhere. */
   struct CheckFailed
   {
      std::string message;
   };

   /** An expected callback did not come. */
   struct TimedOut
   {
      std::string message;
   };

   /** Strict run: stop at the first failure. */
   struct Abort
   {
   };

   void check(bool condition, const std::string & message);
   void skipUnless(bool condition, const std::string & reason);
   void checkBytes(const std::string & what, const Bytes & expected, const Bytes & actual);

   class Steps
   {
   public:
      Steps(bool strict, double stepTimeoutSeconds);
      ~Steps();

      /** Runs one step and prints its line; false when it did not pass. */
      bool step(const std::string & name, const std::function<void()> & body);

      /** A call made after the scenario, outside the counts. */
      void cleanup(const std::string & name, const std::function<void()> & body);

      void result();
      int exitStatus() const;

   private:
      void watch();

      const bool _strict;
      const double _stepTimeout;
      std::mutex _mutex;
      std::string _current;
      std::chrono::steady_clock::time_point _started;
      int _ok = 0;
      int _failed = 0;
      int _skipped = 0;
      bool _over = false;
      std::condition_variable _overChanged;
      std::thread _watcher; // last: it uses the members above
   };

   // ---------------------------------------------------------------------------------------------
   // Callback log
   // ---------------------------------------------------------------------------------------------

   /** One callback as it was delivered: the raw octets of every argument, by argument name. */
   struct Event
   {
      std::string name;
      /** Handles and values as octets, texts as they are, numbers in decimal. */
      std::map<std::string, Bytes> args;
      /** The same arguments in the order of the callback, formatted for the CALLBACK line. */
      std::vector<std::pair<std::string, std::string>> shown;

      bool has(const std::string & key) const { return args.count(key) != 0; }
      const Bytes & operator[](const std::string & key) const;
   };

   struct Federate;

   class Ambassador : public hla::NullFederateAmbassador
   {
   public:
      explicit Ambassador(Federate & federate);

      void connectionLost(std::wstring const & faultDescription) override;
      void reportFederationExecutions(hla::FederationExecutionInformationVector const & report) override;
      void synchronizationPointRegistrationSucceeded(std::wstring const & label) override;
      void synchronizationPointRegistrationFailed(
            std::wstring const & label,
            hla::SynchronizationPointFailureReason reason) override;
      void announceSynchronizationPoint(
            std::wstring const & label,
            hla::VariableLengthData const & userSuppliedTag) override;
      void federationSynchronized(
            std::wstring const & label,
            hla::FederateHandleSet const & failedToSyncSet) override;
      void objectInstanceNameReservationSucceeded(std::wstring const & objectInstanceName) override;
      void objectInstanceNameReservationFailed(std::wstring const & objectInstanceName) override;
      void discoverObjectInstance(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::ObjectClassHandle const & objectClass,
            std::wstring const & objectInstanceName,
            hla::FederateHandle const & producingFederate) override;
      void reflectAttributeValues(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleValueMap const & attributeValues,
            hla::VariableLengthData const & userSuppliedTag,
            hla::TransportationTypeHandle const & transportationType,
            hla::FederateHandle const & producingFederate,
            hla::RegionHandleSet const * optionalSentRegions) override;
      void reflectAttributeValues(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleValueMap const & attributeValues,
            hla::VariableLengthData const & userSuppliedTag,
            hla::TransportationTypeHandle const & transportationType,
            hla::FederateHandle const & producingFederate,
            hla::RegionHandleSet const * optionalSentRegions,
            hla::LogicalTime const & time,
            hla::OrderType sentOrderType,
            hla::OrderType receivedOrderType,
            hla::MessageRetractionHandle const * optionalRetraction) override;
      void receiveInteraction(
            hla::InteractionClassHandle const & interactionClass,
            hla::ParameterHandleValueMap const & parameterValues,
            hla::VariableLengthData const & userSuppliedTag,
            hla::TransportationTypeHandle const & transportationType,
            hla::FederateHandle const & producingFederate,
            const hla::RegionHandleSet * optionalSentRegions) override;
      void receiveInteraction(
            hla::InteractionClassHandle const & interactionClass,
            hla::ParameterHandleValueMap const & parameterValues,
            hla::VariableLengthData const & userSuppliedTag,
            hla::TransportationTypeHandle const & transportationType,
            hla::FederateHandle const & producingFederate,
            hla::RegionHandleSet const * optionalSentRegions,
            hla::LogicalTime const & time,
            hla::OrderType sentOrderType,
            hla::OrderType receivedOrderType,
            hla::MessageRetractionHandle const * optionalRetraction) override;
      void removeObjectInstance(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::VariableLengthData const & userSuppliedTag,
            hla::FederateHandle const & producingFederate) override;
      void provideAttributeValueUpdate(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleSet const & attributes,
            hla::VariableLengthData const & userSuppliedTag) override;
      void requestAttributeOwnershipAssumption(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleSet const & offeredAttributes,
            hla::VariableLengthData const & userSuppliedTag) override;
      void requestDivestitureConfirmation(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleSet const & releasedAttributes,
            hla::VariableLengthData const & userSuppliedTag) override;
      void attributeOwnershipAcquisitionNotification(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleSet const & securedAttributes,
            hla::VariableLengthData const & userSuppliedTag) override;
      void attributeOwnershipUnavailable(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleSet const & attributes,
            hla::VariableLengthData const & userSuppliedTag) override;
      void requestAttributeOwnershipRelease(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleSet const & candidateAttributes,
            hla::VariableLengthData const & userSuppliedTag) override;
      void informAttributeOwnership(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleSet const & attributes,
            hla::FederateHandle const & owner) override;
      void attributeIsNotOwned(
            hla::ObjectInstanceHandle const & objectInstance,
            hla::AttributeHandleSet const & attributes) override;
      void timeRegulationEnabled(hla::LogicalTime const & time) override;
      void timeConstrainedEnabled(hla::LogicalTime const & time) override;
      void timeAdvanceGrant(hla::LogicalTime const & time) override;

   private:
      Federate & _federate;
   };

   /** One joined federate of the scenario: its RTI ambassador, what it learnt, what it was told. */
   struct Federate
   {
      Federate(std::string tag, std::string name);

      const std::string tag;    // "", "A" or "B"
      const std::string prefix; // "", "A." or "B."
      const std::string name;
      Ambassador ambassador;
      std::unique_ptr<hla::RTIambassador> rti;
      bool evoked = true;
      bool connected = false;
      bool joined = false;
      bool creator = false;

      hla::FederateHandle handle;
      hla::ObjectClassHandle objectClass;
      hla::AttributeHandle attributeCups;
      hla::AttributeHandle attributeFlavor;
      hla::InteractionClassHandle interactionClass;
      hla::ParameterHandle parameterTemperature;
      hla::ParameterHandle parameterAccuracy;
      hla::ParameterHandle parameterTimeliness;
      hla::ObjectInstanceHandle instance;
      std::string instanceName;
      double now = 0;
      bool timeKnown = false;

      /** Called by the federate ambassador, on whatever thread delivers the callback. */
      void record(Event event);

      /** Number of callbacks so far: the place from which a later wait starts to look. */
      size_t mark();
      Event event(size_t index);

      /**
       * Index of the first callback of that name, at or after `from`, that the predicate accepts.
       * Evokes callbacks meanwhile when the callback model asks for it.
       */
      size_t await(
            size_t from,
            const std::string & callback,
            const std::function<bool(const Event &)> & accept,
            double seconds);

   private:
      std::mutex _mutex;
      std::condition_variable _arrived;
      std::vector<Event> _events;
   };

   // ---------------------------------------------------------------------------------------------
   // Logical time, whichever of the two standard representations the federation execution uses
   // ---------------------------------------------------------------------------------------------

   struct TimeKit
   {
      bool integer = false;

      std::unique_ptr<hla::LogicalTime> time(double value) const;
      std::unique_ptr<hla::LogicalTimeInterval> interval(double value) const;
      static double value(const hla::LogicalTime & time);
   };
}
