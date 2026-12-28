#include "harness.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <iostream>
#include <sstream>
#include <thread>

#ifdef _WIN32
#include <io.h>
#else
#include <unistd.h>
#endif

namespace interop
{
   namespace
   {
      std::mutex outputMutex;

      double secondsSince(std::chrono::steady_clock::time_point start)
      {
         return std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
      }

      std::string describe(const hla::Exception & e)
      {
         return narrow(e.name()) + ": " + narrow(e.what());
      }

      template<typename HandleSet>
      Bytes joinHandles(const HandleSet & handles, std::string & shown)
      {
         // Sets of handles are kept as the sorted list of their octets, one per line of hexadecimal.
         std::vector<std::string> all;
         for (const auto & handle : handles) {
            all.push_back(hex(handleBytes(handle)));
         }
         std::sort(all.begin(), all.end());
         std::string joined;
         for (const auto & one : all) {
            joined += (joined.empty() ? "" : ",") + one;
         }
         shown = "[" + joined + "]";
         return joined;
      }

      class EventBuilder
      {
      public:
         explicit EventBuilder(const std::string & name) { _event.name = name; }

         template<typename Handle>
         EventBuilder & handle(const std::string & key, const Handle & value)
         {
            return put(key, handleBytes(value), hex(handleBytes(value)));
         }

         template<typename HandleSet>
         EventBuilder & handles(const std::string & key, const HandleSet & values)
         {
            std::string shown;
            Bytes joined = joinHandles(values, shown);
            return put(key, joined, shown);
         }

         EventBuilder & data(const std::string & key, const hla::VariableLengthData & value)
         {
            return put(key, bytesOf(value), hex(bytesOf(value)));
         }

         EventBuilder & text(const std::string & key, const std::wstring & value)
         {
            return put(key, narrow(value), quote(narrow(value)));
         }

         EventBuilder & number(const std::string & key, double value)
         {
            return put(key, interop::number(value), interop::number(value));
         }

         template<typename Map>
         EventBuilder & values(const Map & map)
         {
            for (const auto & entry : map) {
               std::string handle = hex(handleBytes(entry.first));
               put("value:" + handle, bytesOf(entry.second), hex(bytesOf(entry.second)));
            }
            return *this;
         }

         EventBuilder & timed(const hla::LogicalTime & time, hla::OrderType sent, hla::OrderType received)
         {
            number("time", TimeKit::value(time));
            number("sentOrder", sent);
            number("receivedOrder", received);
            return *this;
         }

         Event take() { return std::move(_event); }

      private:
         EventBuilder & put(const std::string & key, const Bytes & raw, const std::string & shown)
         {
            _event.args[key] = raw;
            _event.shown.emplace_back(key, shown);
            return *this;
         }

         Event _event;
      };
   }

   // ---------------------------------------------------------------------------------------------
   // Text
   // ---------------------------------------------------------------------------------------------

   std::string narrow(const std::wstring & text)
   {
      std::string out;
      out.reserve(text.size());
      for (wchar_t c : text) {
         out.push_back(c >= 0x20 && c < 0x7f ? static_cast<char>(c) : (c == L'\n' ? ' ' : '?'));
      }
      return out;
   }

   std::wstring widen(const std::string & text)
   {
      std::wstring out;
      out.reserve(text.size());
      for (char c : text) {
         out.push_back(static_cast<unsigned char>(c));
      }
      return out;
   }

   std::string hex(const Bytes & bytes)
   {
      static const char digits[] = "0123456789abcdef";
      std::string out;
      out.reserve(bytes.size() * 2);
      for (unsigned char c : bytes) {
         out.push_back(digits[c >> 4]);
         out.push_back(digits[c & 15]);
      }
      return out.empty() ? "-" : out;
   }

   std::string quote(const std::string & text)
   {
      return "\"" + text + "\"";
   }

   std::string number(double value)
   {
      std::ostringstream out;
      if (std::floor(value) == value && std::fabs(value) < 1e15) {
         out << static_cast<long long>(value);
      } else {
         out << value;
      }
      return out.str();
   }

   namespace
   {
      FILE * output = stdout;

      // The descriptors 1 and 2 are the standard output and the standard error on every system.
#ifdef _WIN32
      int duplicate(int descriptor) { return _dup(descriptor); }
      bool replace(int descriptor, int with) { return _dup2(with, descriptor) == 0; }
      FILE * streamOf(int descriptor) { return _fdopen(descriptor, "w"); }
#else
      int duplicate(int descriptor) { return dup(descriptor); }
      bool replace(int descriptor, int with) { return dup2(with, descriptor) >= 0; }
      FILE * streamOf(int descriptor) { return fdopen(descriptor, "w"); }
#endif
   }

   void separateOutput()
   {
      // The client library writes its log to the standard output. The lines of the harness keep the
      // original standard output; descriptor 1 becomes the standard error for everything else.
      std::fflush(stdout);
      int original = duplicate(1);
      if (original < 0) {
         return;
      }
      FILE * stream = streamOf(original);
      if (stream == nullptr || !replace(1, 2)) {
         return;
      }
      output = stream;
   }

   void line(const std::string & text)
   {
      std::lock_guard<std::mutex> lock(outputMutex);
      std::fputs(text.c_str(), output);
      std::fputc('\n', output);
      std::fflush(output);
   }

   // ---------------------------------------------------------------------------------------------
   // Steps
   // ---------------------------------------------------------------------------------------------

   void check(bool condition, const std::string & message)
   {
      if (!condition) {
         throw CheckFailed{message};
      }
   }

   void skipUnless(bool condition, const std::string & reason)
   {
      if (!condition) {
         throw Skip{reason};
      }
   }

   void checkBytes(const std::string & what, const Bytes & expected, const Bytes & actual)
   {
      check(expected == actual, what + " is " + hex(actual) + ", expected " + hex(expected));
   }

   Steps::Steps(bool strict, double stepTimeoutSeconds) : _strict(strict), _stepTimeout(stepTimeoutSeconds)
   {
      _watcher = std::thread([this] { watch(); });
   }

   Steps::~Steps()
   {
      {
         std::lock_guard<std::mutex> lock(_mutex);
         _over = true;
      }
      _overChanged.notify_all();
      _watcher.join();
   }

   void Steps::watch()
   {
      // A call whose response never comes blocks its thread for good: the run is abandoned from here.
      std::unique_lock<std::mutex> lock(_mutex);
      while (!_overChanged.wait_for(lock, std::chrono::milliseconds(100), [this] { return _over; })) {
         if (!_current.empty() && secondsSince(_started) > _stepTimeout) {
            ++_failed;
            line("STEP " + _current + " FAIL TimeoutException: the step did not end within "
                 + number(_stepTimeout) + " s");
            line("RESULT FAIL ok=" + std::to_string(_ok) + " failed=" + std::to_string(_failed) + " skipped="
                 + std::to_string(_skipped) + " aborted=timeout");
            std::fflush(nullptr);
            std::_Exit(3);
         }
      }
   }

   bool Steps::step(const std::string & name, const std::function<void()> & body)
   {
      {
         std::lock_guard<std::mutex> lock(_mutex);
         _current = name;
         _started = std::chrono::steady_clock::now();
      }
      std::string failure;
      std::string skipped;
      try {
         body();
      } catch (const Skip & e) {
         skipped = e.reason;
      } catch (const CheckFailed & e) {
         failure = "CheckFailed: " + e.message;
      } catch (const TimedOut & e) {
         failure = "TimeoutException: " + e.message;
      } catch (const hla::Exception & e) {
         failure = describe(e);
      } catch (const std::exception & e) {
         failure = std::string("std::exception: ") + e.what();
      }
      std::lock_guard<std::mutex> lock(_mutex);
      _current.clear();
      if (!skipped.empty()) {
         ++_skipped;
         line("STEP " + name + " SKIP " + skipped);
      } else if (!failure.empty()) {
         ++_failed;
         line("STEP " + name + " FAIL " + failure);
      } else {
         ++_ok;
         line("STEP " + name + " OK");
         return true;
      }
      if (_strict) {
         throw Abort{};
      }
      return false;
   }

   void Steps::cleanup(const std::string & name, const std::function<void()> & body)
   {
      {
         std::lock_guard<std::mutex> lock(_mutex);
         _current = "cleanup." + name;
         _started = std::chrono::steady_clock::now();
      }
      std::string failure;
      try {
         body();
      } catch (const hla::Exception & e) {
         failure = describe(e);
      } catch (const std::exception & e) {
         failure = std::string("std::exception: ") + e.what();
      }
      std::lock_guard<std::mutex> lock(_mutex);
      _current.clear();
      line("CLEANUP " + name + (failure.empty() ? " OK" : " FAIL " + failure));
   }

   void Steps::result()
   {
      std::lock_guard<std::mutex> lock(_mutex);
      bool pass = _failed == 0 && _skipped == 0 && _ok > 0;
      line(std::string("RESULT ") + (pass ? "PASS" : "FAIL") + " ok=" + std::to_string(_ok) + " failed="
           + std::to_string(_failed) + " skipped=" + std::to_string(_skipped));
   }

   int Steps::exitStatus() const
   {
      return _failed == 0 && _skipped == 0 && _ok > 0 ? 0 : 1;
   }

   // ---------------------------------------------------------------------------------------------
   // Callback log
   // ---------------------------------------------------------------------------------------------

   const Bytes & Event::operator[](const std::string & key) const
   {
      static const Bytes none;
      auto found = args.find(key);
      return found == args.end() ? none : found->second;
   }

   Federate::Federate(std::string tag_, std::string name_)
         : tag(std::move(tag_)), prefix(tag.empty() ? "" : tag + "."), name(std::move(name_)), ambassador(*this)
   {
   }

   void Federate::record(Event event)
   {
      std::string text = "CALLBACK " + (tag.empty() ? std::string() : "[" + tag + "] ") + event.name;
      for (const auto & shown : event.shown) {
         text += " " + shown.first + "=" + shown.second;
      }
      line(text);
      {
         std::lock_guard<std::mutex> lock(_mutex);
         _events.push_back(std::move(event));
      }
      _arrived.notify_all();
   }

   size_t Federate::mark()
   {
      std::lock_guard<std::mutex> lock(_mutex);
      return _events.size();
   }

   Event Federate::event(size_t index)
   {
      std::lock_guard<std::mutex> lock(_mutex);
      return _events.at(index);
   }

   size_t Federate::await(
         size_t from,
         const std::string & callback,
         const std::function<bool(const Event &)> & accept,
         double seconds)
   {
      auto start = std::chrono::steady_clock::now();
      size_t next = from;
      for (;;) {
         {
            std::unique_lock<std::mutex> lock(_mutex);
            for (; next < _events.size(); ++next) {
               if (_events[next].name == callback && accept(_events[next])) {
                  return next;
               }
            }
            if (secondsSince(start) > seconds) {
               throw TimedOut{"no matching " + callback + " callback within " + number(seconds) + " s"};
            }
            if (!evoked) {
               _arrived.wait_for(lock, std::chrono::milliseconds(50));
               continue;
            }
         }
         // Evoked model: the callbacks run on this thread, inside the call below.
         rti->evokeMultipleCallbacks(0.02, 0.1);
      }
   }

   Ambassador::Ambassador(Federate & federate) : _federate(federate)
   {
   }

   void Ambassador::connectionLost(std::wstring const & faultDescription)
   {
      _federate.record(EventBuilder("connectionLost").text("fault", faultDescription).take());
   }

   void Ambassador::reportFederationExecutions(hla::FederationExecutionInformationVector const & report)
   {
      std::string names;
      for (const auto & execution : report) {
         names += (names.empty() ? "" : ",") + narrow(execution.federationExecutionName) + "/"
                  + narrow(execution.logicalTimeImplementationName);
      }
      EventBuilder builder("reportFederationExecutions");
      builder.number("count", static_cast<double>(report.size())).text("executions", widen(names));
      _federate.record(builder.take());
   }

   void Ambassador::synchronizationPointRegistrationSucceeded(std::wstring const & label)
   {
      _federate.record(EventBuilder("synchronizationPointRegistrationSucceeded").text("label", label).take());
   }

   void Ambassador::synchronizationPointRegistrationFailed(
         std::wstring const & label,
         hla::SynchronizationPointFailureReason reason)
   {
      _federate.record(
            EventBuilder("synchronizationPointRegistrationFailed").text("label", label).number("reason", reason).take());
   }

   void Ambassador::announceSynchronizationPoint(
         std::wstring const & label,
         hla::VariableLengthData const & userSuppliedTag)
   {
      _federate.record(
            EventBuilder("announceSynchronizationPoint").text("label", label).data("tag", userSuppliedTag).take());
   }

   void Ambassador::federationSynchronized(std::wstring const & label, hla::FederateHandleSet const & failedToSyncSet)
   {
      _federate.record(
            EventBuilder("federationSynchronized").text("label", label).handles("failed", failedToSyncSet).take());
   }

   void Ambassador::objectInstanceNameReservationSucceeded(std::wstring const & objectInstanceName)
   {
      _federate.record(
            EventBuilder("objectInstanceNameReservationSucceeded").text("name", objectInstanceName).take());
   }

   void Ambassador::objectInstanceNameReservationFailed(std::wstring const & objectInstanceName)
   {
      _federate.record(EventBuilder("objectInstanceNameReservationFailed").text("name", objectInstanceName).take());
   }

   void Ambassador::discoverObjectInstance(
         hla::ObjectInstanceHandle const & objectInstance,
         hla::ObjectClassHandle const & objectClass,
         std::wstring const & objectInstanceName,
         hla::FederateHandle const & producingFederate)
   {
      _federate.record(EventBuilder("discoverObjectInstance")
                             .handle("instance", objectInstance)
                             .handle("class", objectClass)
                             .text("name", objectInstanceName)
                             .handle("producer", producingFederate)
                             .take());
   }

   void Ambassador::reflectAttributeValues(
         hla::ObjectInstanceHandle const & objectInstance,
         hla::AttributeHandleValueMap const & attributeValues,
         hla::VariableLengthData const & userSuppliedTag,
         hla::TransportationTypeHandle const & transportationType,
         hla::FederateHandle const & producingFederate,
         hla::RegionHandleSet const *)
   {
      _federate.record(EventBuilder("reflectAttributeValues")
                             .handle("instance", objectInstance)
                             .values(attributeValues)
                             .data("tag", userSuppliedTag)
                             .handle("transportation", transportationType)
                             .handle("producer", producingFederate)
                             .take());
   }

   void Ambassador::reflectAttributeValues(
         hla::ObjectInstanceHandle const & objectInstance,
         hla::AttributeHandleValueMap const & attributeValues,
         hla::VariableLengthData const & userSuppliedTag,
         hla::TransportationTypeHandle const & transportationType,
         hla::FederateHandle const & producingFederate,
         hla::RegionHandleSet const *,
         hla::LogicalTime const & time,
         hla::OrderType sentOrderType,
         hla::OrderType receivedOrderType,
         hla::MessageRetractionHandle const *)
   {
      _federate.record(EventBuilder("reflectAttributeValues")
                             .handle("instance", objectInstance)
                             .values(attributeValues)
                             .data("tag", userSuppliedTag)
                             .handle("transportation", transportationType)
                             .handle("producer", producingFederate)
                             .timed(time, sentOrderType, receivedOrderType)
                             .take());
   }

   void Ambassador::receiveInteraction(
         hla::InteractionClassHandle const & interactionClass,
         hla::ParameterHandleValueMap const & parameterValues,
         hla::VariableLengthData const & userSuppliedTag,
         hla::TransportationTypeHandle const & transportationType,
         hla::FederateHandle const & producingFederate,
         const hla::RegionHandleSet *)
   {
      _federate.record(EventBuilder("receiveInteraction")
                             .handle("class", interactionClass)
                             .values(parameterValues)
                             .data("tag", userSuppliedTag)
                             .handle("transportation", transportationType)
                             .handle("producer", producingFederate)
                             .take());
   }

   void Ambassador::receiveInteraction(
         hla::InteractionClassHandle const & interactionClass,
         hla::ParameterHandleValueMap const & parameterValues,
         hla::VariableLengthData const & userSuppliedTag,
         hla::TransportationTypeHandle const & transportationType,
         hla::FederateHandle const & producingFederate,
         hla::RegionHandleSet const *,
         hla::LogicalTime const & time,
         hla::OrderType sentOrderType,
         hla::OrderType receivedOrderType,
         hla::MessageRetractionHandle const *)
   {
      _federate.record(EventBuilder("receiveInteraction")
                             .handle("class", interactionClass)
                             .values(parameterValues)
                             .data("tag", userSuppliedTag)
                             .handle("transportation", transportationType)
                             .handle("producer", producingFederate)
                             .timed(time, sentOrderType, receivedOrderType)
                             .take());
   }

   void Ambassador::removeObjectInstance(
         hla::ObjectInstanceHandle const & objectInstance,
         hla::VariableLengthData const & userSuppliedTag,
         hla::FederateHandle const & producingFederate)
   {
      _federate.record(EventBuilder("removeObjectInstance")
                             .handle("instance", objectInstance)
                             .data("tag", userSuppliedTag)
                             .handle("producer", producingFederate)
                             .take());
   }

   void Ambassador::provideAttributeValueUpdate(
         hla::ObjectInstanceHandle const & objectInstance,
         hla::AttributeHandleSet const & attributes,
         hla::VariableLengthData const & userSuppliedTag)
   {
      _federate.record(EventBuilder("provideAttributeValueUpdate")
                             .handle("instance", objectInstance)
                             .handles("attributes", attributes)
                             .data("tag", userSuppliedTag)
                             .take());
   }

#define INTEROP_OWNERSHIP_CALLBACK(callback)                                                                 \
   void Ambassador::callback(                                                                                \
         hla::ObjectInstanceHandle const & objectInstance,                                                   \
         hla::AttributeHandleSet const & attributes,                                                         \
         hla::VariableLengthData const & userSuppliedTag)                                                    \
   {                                                                                                         \
      _federate.record(EventBuilder(#callback)                                                               \
                             .handle("instance", objectInstance)                                             \
                             .handles("attributes", attributes)                                              \
                             .data("tag", userSuppliedTag)                                                   \
                             .take());                                                                       \
   }

   INTEROP_OWNERSHIP_CALLBACK(requestAttributeOwnershipAssumption)
   INTEROP_OWNERSHIP_CALLBACK(requestDivestitureConfirmation)
   INTEROP_OWNERSHIP_CALLBACK(attributeOwnershipAcquisitionNotification)
   INTEROP_OWNERSHIP_CALLBACK(attributeOwnershipUnavailable)
   INTEROP_OWNERSHIP_CALLBACK(requestAttributeOwnershipRelease)

#undef INTEROP_OWNERSHIP_CALLBACK

   void Ambassador::informAttributeOwnership(
         hla::ObjectInstanceHandle const & objectInstance,
         hla::AttributeHandleSet const & attributes,
         hla::FederateHandle const & owner)
   {
      _federate.record(EventBuilder("informAttributeOwnership")
                             .handle("instance", objectInstance)
                             .handles("attributes", attributes)
                             .handle("owner", owner)
                             .take());
   }

   void Ambassador::attributeIsNotOwned(
         hla::ObjectInstanceHandle const & objectInstance,
         hla::AttributeHandleSet const & attributes)
   {
      _federate.record(EventBuilder("attributeIsNotOwned")
                             .handle("instance", objectInstance)
                             .handles("attributes", attributes)
                             .take());
   }

   void Ambassador::timeRegulationEnabled(hla::LogicalTime const & time)
   {
      _federate.record(EventBuilder("timeRegulationEnabled").number("time", TimeKit::value(time)).take());
   }

   void Ambassador::timeConstrainedEnabled(hla::LogicalTime const & time)
   {
      _federate.record(EventBuilder("timeConstrainedEnabled").number("time", TimeKit::value(time)).take());
   }

   void Ambassador::timeAdvanceGrant(hla::LogicalTime const & time)
   {
      _federate.record(EventBuilder("timeAdvanceGrant").number("time", TimeKit::value(time)).take());
   }

   // ---------------------------------------------------------------------------------------------
   // Logical time
   // ---------------------------------------------------------------------------------------------

   std::unique_ptr<hla::LogicalTime> TimeKit::time(double value) const
   {
      if (integer) {
         return std::make_unique<hla::HLAinteger64Time>(static_cast<hla::Integer64>(value));
      }
      return std::make_unique<hla::HLAfloat64Time>(value);
   }

   std::unique_ptr<hla::LogicalTimeInterval> TimeKit::interval(double value) const
   {
      if (integer) {
         return std::make_unique<hla::HLAinteger64Interval>(static_cast<hla::Integer64>(value));
      }
      return std::make_unique<hla::HLAfloat64Interval>(value);
   }

   double TimeKit::value(const hla::LogicalTime & time)
   {
      if (auto real = dynamic_cast<const hla::HLAfloat64Time *>(&time)) {
         return real->getTime();
      }
      if (auto whole = dynamic_cast<const hla::HLAinteger64Time *>(&time)) {
         return static_cast<double>(whole->getTime());
      }
      return std::nan("");
   }
}
