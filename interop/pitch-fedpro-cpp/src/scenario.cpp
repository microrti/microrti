// The scripted scenarios, written against the standard HLA 4 C++ API only (namespace rti1516_2025).
// `single` and `pair` use the Restaurant sample FOM module; `chat` uses the FOM module of the chat
// example of this repository and expects one other participant in the room.
#include "scenario.h"

#include <algorithm>
#include <chrono>
#include <cmath>
#include <set>
#include <thread>

namespace interop
{
   namespace
   {
      const char * const OBJECT_CLASS = "HLAobjectRoot.Food.Drink.Soda";
      const char * const ATTRIBUTE_CUPS = "NumberCups";
      const char * const ATTRIBUTE_FLAVOR = "Flavor";
      const char * const INTERACTION_CLASS = "HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed";
      const char * const PARAMETER_TEMPERATURE = "TemperatureOk";
      const char * const PARAMETER_ACCURACY = "AccuracyOk";
      const char * const PARAMETER_TIMELINESS = "TimelinessOk";
      const char * const FEDERATE_TYPE = "PitchFedProCppInterop";
      const char * const SYNCHRONIZATION_POINT = "InteropReady";
      const double LOOKAHEAD = 1;

      const char * const MOM_FEDERATE_CLASS = "HLAobjectRoot.HLAmanager.HLAfederate";
      const char * const MOM_REQUEST = "HLAinteractionRoot.HLAmanager.HLAfederate.HLArequest.HLArequestPublications";
      const char * const MOM_REPORT =
            "HLAinteractionRoot.HLAmanager.HLAfederate.HLAreport.HLAreportInteractionPublication";

      const char * const CHAT_PARTICIPANT = "HLAobjectRoot.Participant";
      const char * const CHAT_COMMUNICATION = "HLAinteractionRoot.Communication";

      const Bytes TAG_UPDATE = "update-1";
      const Bytes TAG_INTERACTION = "interaction-1";
      const Bytes TAG_TIMED = "interaction-timed";
      const Bytes TAG_DELETE = "delete-1";
      const Bytes TAG_SYNC = "sync-1";
      const Bytes TAG_MOM_UPDATE = "mom-update";
      const Bytes TAG_MOM_REQUEST = "mom-request";
      const Bytes TAG_DIVEST = "own-divest";
      const Bytes TAG_ACQUIRE = "own-acquire";
      const Bytes TAG_TAKE_BACK = "own-take-back";
      const Bytes TAG_OWN_UPDATE = "own-update";

      template<typename Handle>
      std::string key(const Handle & handle)
      {
         return "value:" + hex(handleBytes(handle));
      }

      template<typename Handle>
      void checkHandle(const std::string & what, const Handle & expected, const Bytes & actual)
      {
         check(handleBytes(expected) == actual, what + " is " + hex(actual) + ", expected " + hex(handleBytes(expected)));
      }

      Bytes fixedRecordOfBooleans(bool first, bool second, bool third)
      {
         hla::HLAfixedRecord record;
         record.appendElement(hla::HLAboolean(first));
         record.appendElement(hla::HLAboolean(second));
         record.appendElement(hla::HLAboolean(third));
         return bytesOf(record.encode());
      }

      /** The MOM form of a handle (clause 11): a variable array of octets around the octets of the handle. */
      Bytes wrapHandle(const Bytes & handle)
      {
         hla::HLAvariableArray array{hla::HLAbyte()};
         for (char octet : handle) {
            array.addElement(hla::HLAbyte(static_cast<hla::Octet>(octet)));
         }
         return bytesOf(array.encode());
      }

      Bytes octetsOf(const hla::HLAvariableArray & array)
      {
         Bytes handle;
         for (size_t i = 0; i < array.size(); ++i) {
            handle.push_back(static_cast<char>(dynamic_cast<const hla::HLAbyte &>(array.get(i)).get()));
         }
         return handle;
      }

      /** Decodes with the encoders of the client library; a value not consumed to its last octet fails. */
      Bytes unwrapHandle(const std::string & what, const Bytes & encoded)
      {
         hla::HLAvariableArray array{hla::HLAbyte()};
         array.decode(dataOf(encoded));
         check(array.getEncodedLength() == encoded.size(),
               what + ": " + std::to_string(encoded.size()) + " octets, of which the decoder used "
               + std::to_string(array.getEncodedLength()));
         return octetsOf(array);
      }

      std::set<Bytes> unwrapHandleList(const std::string & what, const Bytes & encoded)
      {
         hla::HLAvariableArray inner{hla::HLAbyte()};
         // The cast selects the constructor that takes a prototype element: without it the argument,
         // itself a variable array, selects the copy constructor.
         hla::HLAvariableArray list(static_cast<const hla::DataElement &>(inner));
         list.decode(dataOf(encoded));
         check(list.getEncodedLength() == encoded.size(),
               what + ": " + std::to_string(encoded.size()) + " octets, of which the decoder used "
               + std::to_string(list.getEncodedLength()));
         std::set<Bytes> handles;
         for (size_t i = 0; i < list.size(); ++i) {
            handles.insert(octetsOf(dynamic_cast<const hla::HLAvariableArray &>(list.get(i))));
         }
         return handles;
      }

      std::string unicodeString(const std::string & what, const Bytes & encoded)
      {
         hla::HLAunicodeString text;
         text.decode(dataOf(encoded));
         check(text.getEncodedLength() == encoded.size(),
               what + ": " + std::to_string(encoded.size()) + " octets, of which the decoder used "
               + std::to_string(text.getEncodedLength()));
         return narrow(text.get());
      }

      std::string showSet(const std::set<Bytes> & handles)
      {
         std::string text;
         for (const auto & handle : handles) {
            text += (text.empty() ? "" : ",") + hex(handle);
         }
         return "[" + text + "]";
      }
   }

   Scenario::Scenario(const Options & options, Steps & steps) : _options(options), _steps(steps)
   {
      _kit.integer = options.integerTime();
      _cups = bytesOf(hla::HLAunsignedInteger16BE(3).encode());
      _flavor = bytesOf(hla::HLAinteger32BE(102).encode());
      _temperature = fixedRecordOfBooleans(true, true, false);
      _accuracy = fixedRecordOfBooleans(true, false, true);
      _timeliness = bytesOf(hla::HLAboolean(true).encode());
   }

   void Scenario::run()
   {
      try {
         if (_options.mode == "pair") {
            pair();
         } else if (_options.mode == "chat") {
            chat();
         } else {
            single();
         }
      } catch (const Abort &) {
         // strict run: stopped at the first failure
      }
      cleanup();
   }

   Federate & Scenario::federate(const std::string & tag, const std::string & name)
   {
      _federates.push_back(std::make_unique<Federate>(tag, name));
      _federates.back()->evoked = !_options.immediate;
      return *_federates.back();
   }

   void Scenario::needJoined(Federate & f)
   {
      skipUnless(f.joined, f.name + " has not joined");
   }

   // ---------------------------------------------------------------------------------------------
   // Scenarios
   // ---------------------------------------------------------------------------------------------

   void Scenario::single()
   {
      Federate & f = federate("", "Interop");
      connect(f);
      listFederationExecutions(f);
      createFederationExecution(f);
      join(f);
      handles(f);
      publishObjectClass(f);
      subscribeObjectClass(f);
      publishInteractionClass(f);
      subscribeInteractionClass(f);
      registerObjectInstance(f);
      update(f);
      send(f);
      if (_options.mom) {
         mom(f, f);
      }
      if (_options.sync) {
         synchronizeAlone(f);
      }
      evoke();
      if (_options.time) {
         // A lone constrained regulator may be unable to advance (8.1): the pair scenario has the
         // constrained federate.
         enableTimeRegulation(f);
         for (int i = 1; i <= _options.timeSteps; ++i) {
            advance(f, LOOKAHEAD, "-" + std::to_string(i));
         }
         queryLogicalTime(f);
      }
      resign(f);
      destroyFederationExecution(f);
      disconnect(f);
   }

   void Scenario::pair()
   {
      Federate & a = federate("A", "InteropA");
      Federate & b = federate("B", "InteropB");
      connect(a);
      connect(b);
      createFederationExecution(a);
      join(a);
      join(b);
      handles(a);
      handles(b);
      _steps.step("sameHandles", [&] {
         needJoined(a);
         needJoined(b);
         // Handles designate FOM elements for the whole federation execution: both must have the same.
         checkHandle(OBJECT_CLASS, a.objectClass, handleBytes(b.objectClass));
         checkHandle(ATTRIBUTE_CUPS, a.attributeCups, handleBytes(b.attributeCups));
         checkHandle(ATTRIBUTE_FLAVOR, a.attributeFlavor, handleBytes(b.attributeFlavor));
         checkHandle(INTERACTION_CLASS, a.interactionClass, handleBytes(b.interactionClass));
         checkHandle(PARAMETER_TEMPERATURE, a.parameterTemperature, handleBytes(b.parameterTemperature));
         checkHandle(PARAMETER_ACCURACY, a.parameterAccuracy, handleBytes(b.parameterAccuracy));
         checkHandle(PARAMETER_TIMELINESS, a.parameterTimeliness, handleBytes(b.parameterTimeliness));
         check(a.objectClass.isValid() && a.interactionClass.isValid(), "A has no class handles");
         check(handleBytes(a.handle) != handleBytes(b.handle), "both federates got the same federate handle");
      });
      publishObjectClass(a);
      publishInteractionClass(a);
      subscribeObjectClass(b);
      subscribeInteractionClass(b);

      size_t beforeRegister = b.mark();
      registerObjectInstance(a);
      _steps.step("B.discoverObjectInstance", [&] {
         needJoined(b);
         skipUnless(a.instance.isValid(), "A registered no object instance");
         Event event = b.event(b.await(beforeRegister, "discoverObjectInstance", [&](const Event & e) {
            return e["instance"] == handleBytes(a.instance);
         }, _options.waitSeconds));
         b.instance = b.rti->decodeObjectInstanceHandle(dataOf(event["instance"]));
         checkHandle("object class", b.objectClass, event["class"]);
         check(event["name"] == a.instanceName,
               "object instance name is " + quote(event["name"]) + ", expected " + quote(a.instanceName));
         checkHandle("producing federate", a.handle, event["producer"]);
      });

      size_t beforeUpdate = b.mark();
      update(a);
      _steps.step("B.reflectAttributeValues", [&] {
         needJoined(b);
         skipUnless(b.instance.isValid(), "B discovered no object instance");
         // One update may be reflected in several parts (6.11): look for each attribute.
         checkReflected(b, beforeUpdate, a, b.attributeCups, ATTRIBUTE_CUPS, _cups, TAG_UPDATE);
         checkReflected(b, beforeUpdate, a, b.attributeFlavor, ATTRIBUTE_FLAVOR, _flavor, TAG_UPDATE);
      });

      size_t beforeSend = b.mark();
      send(a);
      _steps.step("B.receiveInteraction", [&] {
         needJoined(b);
         Event event = b.event(b.await(beforeSend, "receiveInteraction", [&](const Event & e) {
            return !e.has("time") && e["class"] == handleBytes(b.interactionClass);
         }, _options.waitSeconds));
         checkParameters(b, event);
         checkBytes("user-supplied tag", TAG_INTERACTION, event["tag"]);
         checkHandle("producing federate", a.handle, event["producer"]);
      });

      if (_options.mom) {
         mom(b, a);
      }
      if (_options.ownership) {
         ownership(a, b);
      }
      if (_options.sync) {
         synchronize(a, b);
      }
      if (_options.time) {
         timestampedExchange(a, b);
      }

      size_t beforeDelete = b.mark();
      _steps.step("A.deleteObjectInstance", [&] {
         needJoined(a);
         skipUnless(a.instance.isValid(), "A registered no object instance");
         a.rti->deleteObjectInstance(a.instance, dataOf(TAG_DELETE));
      });
      _steps.step("B.removeObjectInstance", [&] {
         needJoined(b);
         skipUnless(b.instance.isValid(), "B discovered no object instance");
         Event event = b.event(b.await(beforeDelete, "removeObjectInstance", [&](const Event & e) {
            return e["instance"] == handleBytes(b.instance);
         }, _options.waitSeconds));
         checkBytes("user-supplied tag", TAG_DELETE, event["tag"]);
         checkHandle("producing federate", a.handle, event["producer"]);
      });

      evoke();
      resign(a);
      resign(b);
      destroyFederationExecution(a);
      disconnect(a);
      disconnect(b);
   }

   /** One participant of a chat room that another implementation shares (see tools/with_chat.sh). */
   void Scenario::chat()
   {
      Federate & f = federate("", _options.name);
      hla::ObjectClassHandle participant;
      hla::AttributeHandle nameAttribute;
      hla::InteractionClassHandle communication;
      hla::ParameterHandle sender;
      hla::ParameterHandle message;
      hla::ObjectInstanceHandle me;
      hla::ObjectInstanceHandle peer;
      const Bytes myName = bytesOf(hla::HLAunicodeString(widen(f.name)).encode());

      connect(f);
      _steps.step("createFederationExecution", [&] {
         skipUnless(f.connected, "not connected");
         try {
            create(f);
            f.creator = true;
            line("INFO createFederationExecution created=true");
         } catch (const hla::FederationExecutionAlreadyExists &) {
            line("INFO createFederationExecution created=false");
         }
      });
      size_t start = f.mark();
      join(f);
      _steps.step("handles", [&] {
         needJoined(f);
         participant = f.rti->getObjectClassHandle(widen(CHAT_PARTICIPANT));
         nameAttribute = f.rti->getAttributeHandle(participant, L"Name");
         communication = f.rti->getInteractionClassHandle(widen(CHAT_COMMUNICATION));
         sender = f.rti->getParameterHandle(communication, L"Sender");
         message = f.rti->getParameterHandle(communication, L"Message");
      });
      _steps.step("publishAndSubscribe", [&] {
         needJoined(f);
         skipUnless(participant.isValid() && communication.isValid(), "no class handles");
         f.rti->publishObjectClassAttributes(participant, {nameAttribute});
         f.rti->publishInteractionClass(communication);
         f.rti->subscribeInteractionClass(communication);
         f.rti->subscribeObjectClassAttributes(participant, {nameAttribute});
      });
      _steps.step("reserveObjectInstanceName", [&] {
         needJoined(f);
         size_t before = f.mark();
         f.rti->reserveObjectInstanceName(widen(f.name));
         f.await(before, "objectInstanceNameReservationSucceeded", [&](const Event & e) {
            return e["name"] == f.name;
         }, _options.waitSeconds);
      });
      _steps.step("registerObjectInstance", [&] {
         needJoined(f);
         skipUnless(participant.isValid(), "no class handles");
         me = f.rti->registerObjectInstance(participant, widen(f.name));
         hla::AttributeHandleValueMap values;
         values[nameAttribute] = dataOf(myName);
         f.rti->updateAttributeValues(me, values, hla::VariableLengthData());
      });
      _steps.step("discoverPeer", [&] {
         needJoined(f);
         skipUnless(participant.isValid(), "no class handles");
         // The other participant names its object instance after itself.
         Event event = f.event(f.await(start, "discoverObjectInstance", [&](const Event & e) {
            return e["name"] == _options.peer;
         }, _options.waitSeconds));
         checkHandle("object class", participant, event["class"]);
         peer = f.rti->decodeObjectInstanceHandle(dataOf(event["instance"]));
      });
      _steps.step("reflectPeerName", [&] {
         needJoined(f);
         skipUnless(peer.isValid(), "the other participant was not discovered");
         // The update the peer made before this federate subscribed is not replayed: ask for it.
         size_t before = f.mark();
         f.rti->requestAttributeValueUpdate(peer, {nameAttribute}, hla::VariableLengthData());
         Event event = f.event(f.await(before, "reflectAttributeValues", [&](const Event & e) {
            return e["instance"] == handleBytes(peer) && e.has(key(nameAttribute));
         }, _options.waitSeconds));
         std::string told = unicodeString("Name", event[key(nameAttribute)]);
         check(told == _options.peer, "the peer says its name is " + quote(told));
      });
      _steps.step("sendInteraction", [&] {
         needJoined(f);
         skipUnless(communication.isValid(), "no class handles");
         hla::ParameterHandleValueMap values;
         values[sender] = dataOf(myName);
         values[message] = dataOf(bytesOf(hla::HLAunicodeString(widen(_options.say)).encode()));
         f.rti->sendInteraction(communication, values, hla::VariableLengthData());
      });
      _steps.step("receiveInteraction", [&] {
         needJoined(f);
         skipUnless(communication.isValid(), "no class handles");
         std::string heard;
         f.await(start, "receiveInteraction", [&](const Event & e) {
            if (e["class"] != handleBytes(communication) || !e.has(key(sender)) || !e.has(key(message))) {
               return false;
            }
            if (unicodeString("Sender", e[key(sender)]) != _options.peer) {
               return false;
            }
            heard = unicodeString("Message", e[key(message)]);
            return _options.expect.empty() || heard == _options.expect;
         }, _options.waitSeconds);
         line("INFO receiveInteraction sender=" + quote(_options.peer) + " message=" + quote(heard));
      });
      resign(f);
      _steps.step("destroyFederationExecution", [&] {
         skipUnless(f.connected, "not connected");
         try {
            f.rti->destroyFederationExecution(widen(_options.federation));
            line("INFO destroyFederationExecution destroyed=true");
         } catch (const hla::FederatesCurrentlyJoined &) {
            // The room is the other participant's as long as it stays.
            line("INFO destroyFederationExecution destroyed=false");
         }
         f.creator = false;
      });
      disconnect(f);
   }

   // ---------------------------------------------------------------------------------------------
   // Steps of the base scenario
   // ---------------------------------------------------------------------------------------------

   void Scenario::connect(Federate & f)
   {
      _steps.step(f.prefix + "connect", [&] {
         f.rti = hla::RTIambassadorFactory().createRTIambassador();
         // The form of the RTI address and of the additional settings belongs to each client library
         // (4.2 leaves both to the implementation).
         std::string address = _options.address;
         std::string settings;
         if (_options.addressScheme) {
            // The transport is the scheme of the address; the settings are KEY=VALUE lines.
            if (!_options.embedded()) {
               address = _options.scheme() + "://" + address;
            }
            settings = "FED_TIMEOUT_CONNECT=" + std::to_string(_options.connectTimeout);
            if (!_options.settings.empty()) {
               std::string more = _options.settings;
               std::replace(more.begin(), more.end(), ',', '\n');
               settings += "\n" + more;
            }
         } else {
            settings = "FedPro.connect.protocol=" + _options.protocol + ",FedPro.connect.timeout="
                       + std::to_string(_options.connectTimeout);
            if (_options.trace) {
               settings += ",FedPro.log.console.level=trace";
            }
            if (!_options.settings.empty()) {
               settings += "," + _options.settings;
            }
         }
         hla::RtiConfiguration configuration = hla::RtiConfiguration::createConfiguration()
               .withRtiAddress(widen(address))
               .withAdditionalSettings(widen(settings));
         hla::ConfigurationResult result = f.rti->connect(
               f.ambassador, _options.immediate ? hla::HLA_IMMEDIATE : hla::HLA_EVOKED, configuration);
         f.connected = true;
         line("INFO " + f.prefix + "connect configurationUsed=" + (result.configurationUsed ? "true" : "false")
              + " addressUsed=" + (result.addressUsed ? "true" : "false") + " additionalSettingsResult="
              + std::to_string(result.additionalSettingsResult) + " message=" + quote(narrow(result.message)));
      });
   }

   void Scenario::listFederationExecutions(Federate & f)
   {
      _steps.step(f.prefix + "listFederationExecutions", [&] {
         skipUnless(f.connected, "not connected");
         size_t before = f.mark();
         f.rti->listFederationExecutions();
         f.await(before, "reportFederationExecutions", [](const Event &) { return true; }, _options.waitSeconds);
      });
   }

   void Scenario::create(Federate & f)
   {
      std::vector<std::wstring> modules{widen(_options.fom)};
      if (_options.logicalTime == "default") {
         // The default argument of the API: no logical time implementation named (4.5, 12.12.5.1).
         f.rti->createFederationExecution(widen(_options.federation), modules);
      } else {
         f.rti->createFederationExecution(widen(_options.federation), modules, widen(_options.logicalTime));
      }
   }

   void Scenario::createFederationExecution(Federate & f)
   {
      _steps.step(f.prefix + "createFederationExecution", [&] {
         skipUnless(f.connected, "not connected");
         create(f);
         f.creator = true;
      });
   }

   void Scenario::join(Federate & f)
   {
      _steps.step(f.prefix + "joinFederationExecution", [&] {
         skipUnless(f.connected, "not connected");
         f.handle = f.rti->joinFederationExecution(widen(f.name), widen(FEDERATE_TYPE), widen(_options.federation));
         f.joined = true;
         line("INFO " + f.prefix + "joinFederationExecution federate=" + hex(handleBytes(f.handle)) + " timeFactory="
              + quote(narrow(f.rti->getTimeFactory()->getName())));
         check(f.handle.isValid(), "the federate handle is not valid");
         std::wstring name = f.rti->getFederateName(f.handle);
         check(narrow(name) == f.name, "the RTI names the federate " + quote(narrow(name)));
      });
   }

   void Scenario::handles(Federate & f)
   {
      _steps.step(f.prefix + "handles", [&] {
         needJoined(f);
         f.objectClass = f.rti->getObjectClassHandle(widen(OBJECT_CLASS));
         f.attributeCups = f.rti->getAttributeHandle(f.objectClass, widen(ATTRIBUTE_CUPS));
         f.attributeFlavor = f.rti->getAttributeHandle(f.objectClass, widen(ATTRIBUTE_FLAVOR));
         f.interactionClass = f.rti->getInteractionClassHandle(widen(INTERACTION_CLASS));
         f.parameterTemperature = f.rti->getParameterHandle(f.interactionClass, widen(PARAMETER_TEMPERATURE));
         f.parameterAccuracy = f.rti->getParameterHandle(f.interactionClass, widen(PARAMETER_ACCURACY));
         f.parameterTimeliness = f.rti->getParameterHandle(f.interactionClass, widen(PARAMETER_TIMELINESS));
         line("INFO " + f.prefix + "handles objectClass=" + hex(handleBytes(f.objectClass)) + " " + ATTRIBUTE_CUPS
              + "=" + hex(handleBytes(f.attributeCups)) + " " + ATTRIBUTE_FLAVOR + "="
              + hex(handleBytes(f.attributeFlavor)) + " interactionClass=" + hex(handleBytes(f.interactionClass))
              + " " + PARAMETER_TEMPERATURE + "=" + hex(handleBytes(f.parameterTemperature)) + " "
              + PARAMETER_ACCURACY + "=" + hex(handleBytes(f.parameterAccuracy)) + " " + PARAMETER_TIMELINESS + "="
              + hex(handleBytes(f.parameterTimeliness)));
         // The names must come back from the handles as well.
         check(narrow(f.rti->getObjectClassName(f.objectClass)) == OBJECT_CLASS,
               "object class name is " + quote(narrow(f.rti->getObjectClassName(f.objectClass))));
         check(narrow(f.rti->getAttributeName(f.objectClass, f.attributeFlavor)) == ATTRIBUTE_FLAVOR,
               "attribute name is " + quote(narrow(f.rti->getAttributeName(f.objectClass, f.attributeFlavor))));
         check(narrow(f.rti->getInteractionClassName(f.interactionClass)) == INTERACTION_CLASS,
               "interaction class name is " + quote(narrow(f.rti->getInteractionClassName(f.interactionClass))));
      });
   }

   void Scenario::publishObjectClass(Federate & f)
   {
      _steps.step(f.prefix + "publishObjectClassAttributes", [&] {
         needJoined(f);
         skipUnless(f.objectClass.isValid(), "no object class handle");
         f.rti->publishObjectClassAttributes(f.objectClass, {f.attributeCups, f.attributeFlavor});
      });
   }

   void Scenario::subscribeObjectClass(Federate & f)
   {
      _steps.step(f.prefix + "subscribeObjectClassAttributes", [&] {
         needJoined(f);
         skipUnless(f.objectClass.isValid(), "no object class handle");
         f.rti->subscribeObjectClassAttributes(f.objectClass, {f.attributeCups, f.attributeFlavor});
      });
   }

   void Scenario::publishInteractionClass(Federate & f)
   {
      _steps.step(f.prefix + "publishInteractionClass", [&] {
         needJoined(f);
         skipUnless(f.interactionClass.isValid(), "no interaction class handle");
         f.rti->publishInteractionClass(f.interactionClass);
      });
   }

   void Scenario::subscribeInteractionClass(Federate & f)
   {
      _steps.step(f.prefix + "subscribeInteractionClass", [&] {
         needJoined(f);
         skipUnless(f.interactionClass.isValid(), "no interaction class handle");
         f.rti->subscribeInteractionClass(f.interactionClass);
      });
   }

   void Scenario::registerObjectInstance(Federate & f)
   {
      _steps.step(f.prefix + "registerObjectInstance", [&] {
         needJoined(f);
         skipUnless(f.objectClass.isValid(), "no object class handle");
         f.instance = f.rti->registerObjectInstance(f.objectClass);
         check(f.instance.isValid(), "the object instance handle is not valid");
      });
      _steps.step(f.prefix + "getObjectInstanceName", [&] {
         needJoined(f);
         skipUnless(f.instance.isValid(), "no object instance");
         f.instanceName = narrow(f.rti->getObjectInstanceName(f.instance));
         line("INFO " + f.prefix + "getObjectInstanceName instance=" + hex(handleBytes(f.instance)) + " name="
              + quote(f.instanceName));
         check(!f.instanceName.empty(), "the object instance has no name");
         checkHandle("handle of that name", f.instance,
                     handleBytes(f.rti->getObjectInstanceHandle(widen(f.instanceName))));
      });
   }

   void Scenario::update(Federate & f)
   {
      _steps.step(f.prefix + "updateAttributeValues", [&] {
         needJoined(f);
         skipUnless(f.instance.isValid(), "no object instance");
         hla::AttributeHandleValueMap values;
         values[f.attributeCups] = dataOf(_cups);
         values[f.attributeFlavor] = dataOf(_flavor);
         f.rti->updateAttributeValues(f.instance, values, dataOf(TAG_UPDATE));
      });
   }

   hla::ParameterHandleValueMap Scenario::parameters(Federate & f)
   {
      hla::ParameterHandleValueMap values;
      values[f.parameterTemperature] = dataOf(_temperature);
      values[f.parameterAccuracy] = dataOf(_accuracy);
      values[f.parameterTimeliness] = dataOf(_timeliness);
      return values;
   }

   void Scenario::send(Federate & f)
   {
      _steps.step(f.prefix + "sendInteraction", [&] {
         needJoined(f);
         skipUnless(f.interactionClass.isValid(), "no interaction class handle");
         f.rti->sendInteraction(f.interactionClass, parameters(f), dataOf(TAG_INTERACTION));
      });
   }

   void Scenario::checkReflected(
         Federate & receiver,
         size_t from,
         Federate & owner,
         const hla::AttributeHandle & attribute,
         const std::string & name,
         const Bytes & expected,
         const Bytes & tag)
   {
      Event event = receiver.event(receiver.await(from, "reflectAttributeValues", [&](const Event & e) {
         return e["instance"] == handleBytes(receiver.instance) && e.has(key(attribute));
      }, _options.waitSeconds));
      checkBytes("value of " + name, expected, event[key(attribute)]);
      checkBytes("user-supplied tag", tag, event["tag"]);
      checkHandle("producing federate", owner.handle, event["producer"]);
   }

   void Scenario::checkParameters(Federate & receiver, const Event & event)
   {
      checkBytes(PARAMETER_TEMPERATURE, _temperature, event[key(receiver.parameterTemperature)]);
      checkBytes(PARAMETER_ACCURACY, _accuracy, event[key(receiver.parameterAccuracy)]);
      checkBytes(PARAMETER_TIMELINESS, _timeliness, event[key(receiver.parameterTimeliness)]);
   }

   void Scenario::evoke()
   {
      _steps.step("evokeCallbacks", [&] {
         // Whatever the RTI still has for the federates is delivered here, and printed.
         auto end = std::chrono::steady_clock::now()
                    + std::chrono::milliseconds(static_cast<long>(_options.evokeSeconds * 1000));
         while (std::chrono::steady_clock::now() < end) {
            for (auto & f : _federates) {
               if (f->connected && f->evoked) {
                  f->rti->evokeMultipleCallbacks(0.0, 0.05);
               }
            }
            std::this_thread::sleep_for(std::chrono::milliseconds(20));
         }
      });
   }

   void Scenario::resign(Federate & f)
   {
      _steps.step(f.prefix + "resignFederationExecution", [&] {
         needJoined(f);
         f.rti->resignFederationExecution(hla::CANCEL_THEN_DELETE_THEN_DIVEST);
         f.joined = false;
      });
   }

   void Scenario::destroyFederationExecution(Federate & f)
   {
      _steps.step(f.prefix + "destroyFederationExecution", [&] {
         skipUnless(f.creator, "the federation execution was not created");
         f.rti->destroyFederationExecution(widen(_options.federation));
         f.creator = false;
      });
   }

   void Scenario::disconnect(Federate & f)
   {
      _steps.step(f.prefix + "disconnect", [&] {
         skipUnless(f.connected, "not connected");
         f.rti->disconnect();
         f.connected = false;
      });
   }

   /** Leaves nothing behind on the RTI after a failed or abandoned run. */
   void Scenario::cleanup()
   {
      for (auto & f : _federates) {
         if (f->joined) {
            _steps.cleanup(f->prefix + "resignFederationExecution", [&] {
               f->rti->resignFederationExecution(hla::CANCEL_THEN_DELETE_THEN_DIVEST);
            });
            f->joined = false;
         }
      }
      for (auto & f : _federates) {
         if (f->creator && f->connected) {
            _steps.cleanup(f->prefix + "destroyFederationExecution", [&] {
               f->rti->destroyFederationExecution(widen(_options.federation));
            });
         }
      }
      for (auto & f : _federates) {
         if (f->connected) {
            _steps.cleanup(f->prefix + "disconnect", [&] { f->rti->disconnect(); });
            f->connected = false;
         }
      }
   }

   // ---------------------------------------------------------------------------------------------
   // --time (clause 8)
   // ---------------------------------------------------------------------------------------------

   void Scenario::enableTimeRegulation(Federate & f)
   {
      size_t before = f.mark();
      bool asked = _steps.step(f.prefix + "enableTimeRegulation", [&] {
         needJoined(f);
         f.rti->enableTimeRegulation(*_kit.interval(LOOKAHEAD));
      });
      _steps.step(f.prefix + "timeRegulationEnabled", [&] {
         skipUnless(asked, "time regulation was not requested");
         Event event = f.event(f.await(before, "timeRegulationEnabled", [](const Event &) { return true; },
                                       _options.waitSeconds));
         f.now = std::stod(event["time"]);
         f.timeKnown = true;
      });
   }

   void Scenario::enableTimeConstrained(Federate & f)
   {
      size_t before = f.mark();
      bool asked = _steps.step(f.prefix + "enableTimeConstrained", [&] {
         needJoined(f);
         f.rti->enableTimeConstrained();
      });
      _steps.step(f.prefix + "timeConstrainedEnabled", [&] {
         skipUnless(asked, "time constrained was not requested");
         Event event = f.event(f.await(before, "timeConstrainedEnabled", [](const Event &) { return true; },
                                       _options.waitSeconds));
         f.now = std::stod(event["time"]);
         f.timeKnown = true;
      });
   }

   void Scenario::advance(Federate & f, double by, const std::string & suffix)
   {
      size_t before = f.mark();
      double target = f.now + by;
      bool asked = _steps.step(f.prefix + "timeAdvanceRequest" + suffix, [&] {
         needJoined(f);
         skipUnless(f.timeKnown, "the logical time of the federate is not known");
         f.rti->timeAdvanceRequest(*_kit.time(target));
      });
      _steps.step(f.prefix + "timeAdvanceGrant" + suffix, [&] {
         skipUnless(asked, "the advance was not requested");
         Event event = f.event(f.await(before, "timeAdvanceGrant", [](const Event &) { return true; },
                                       _options.waitSeconds));
         double granted = std::stod(event["time"]);
         f.now = granted;
         check(granted == target, "granted time is " + number(granted) + ", requested " + number(target));
      });
   }

   void Scenario::queryLogicalTime(Federate & f)
   {
      _steps.step(f.prefix + "queryLogicalTime", [&] {
         needJoined(f);
         skipUnless(f.timeKnown, "the logical time of the federate is not known");
         std::unique_ptr<hla::LogicalTime> time = _kit.time(-1);
         f.rti->queryLogicalTime(*time);
         check(TimeKit::value(*time) == f.now,
               "logical time is " + number(TimeKit::value(*time)) + ", expected " + number(f.now));
      });
   }

   /** A regulates, B is constrained: an interaction A stamps must reach B in timestamp order (8.1). */
   void Scenario::timestampedExchange(Federate & a, Federate & b)
   {
      enableTimeRegulation(a);
      enableTimeConstrained(b);
      double stamp = -1;
      size_t sent = 0;
      bool wasSent = _steps.step("A.sendInteractionWithTime", [&] {
         needJoined(a);
         skipUnless(a.timeKnown, "the logical time of A is not known");
         sent = b.mark();
         stamp = a.now + LOOKAHEAD;
         hla::MessageRetractionHandle retraction = a.rti->sendInteraction(
               a.interactionClass, parameters(a), dataOf(TAG_TIMED), *_kit.time(stamp));
         line("INFO A.sendInteractionWithTime time=" + number(stamp) + " retractionHandleIsValid="
              + (retraction.isValid() ? "true" : "false"));
      });
      advance(a, 2 * LOOKAHEAD, "");

      size_t requested = 0;
      bool wasRequested = _steps.step("B.timeAdvanceRequest", [&] {
         needJoined(b);
         skipUnless(wasSent, "A.sendInteractionWithTime failed");
         requested = b.mark();
         b.rti->timeAdvanceRequest(*_kit.time(stamp));
      });
      size_t received = 0;
      bool wasReceived = _steps.step("B.receiveInteractionWithTime", [&] {
         skipUnless(wasSent && wasRequested, "the timestamped interaction was not sent or the advance not requested");
         received = b.await(sent, "receiveInteraction", [&](const Event & e) {
            return e.has("time") && e["tag"] == TAG_TIMED;
         }, _options.waitSeconds);
         Event event = b.event(received);
         checkParameters(b, event);
         checkHandle("producing federate", a.handle, event["producer"]);
         check(std::stod(event["time"]) == stamp, "timestamp is " + event["time"] + ", expected " + number(stamp));
         check(event["sentOrder"] == number(hla::TIMESTAMP), "sent order type is " + event["sentOrder"]);
         check(event["receivedOrder"] == number(hla::TIMESTAMP), "received order type is " + event["receivedOrder"]);
      });
      _steps.step("B.timeAdvanceGrant", [&] {
         skipUnless(wasRequested, "B.timeAdvanceRequest failed");
         size_t grant = b.await(requested, "timeAdvanceGrant", [](const Event &) { return true; },
                                _options.waitSeconds);
         double granted = std::stod(b.event(grant)["time"]);
         b.now = granted;
         check(granted == stamp, "granted time is " + number(granted) + ", requested " + number(stamp));
         if (wasReceived) {
            check(received < grant, "the timestamped interaction was delivered after the grant of its own time");
         }
      });
      queryLogicalTime(a);
      queryLogicalTime(b);
      // B is constrained and granted: allow the receive-order removal that follows (8.15).
      _steps.step("B.enableAsynchronousDelivery", [&] {
         needJoined(b);
         b.rti->enableAsynchronousDelivery();
      });
   }

   // ---------------------------------------------------------------------------------------------
   // --sync (4.11 to 4.15)
   // ---------------------------------------------------------------------------------------------

   void Scenario::synchronizeAlone(Federate & f)
   {
      size_t before = f.mark();
      bool registered = _steps.step(f.prefix + "sync.registerFederationSynchronizationPoint", [&] {
         needJoined(f);
         f.rti->registerFederationSynchronizationPoint(widen(SYNCHRONIZATION_POINT), dataOf(TAG_SYNC));
         f.await(before, "synchronizationPointRegistrationSucceeded", [](const Event & e) {
            return e["label"] == SYNCHRONIZATION_POINT;
         }, _options.waitSeconds);
      });
      _steps.step(f.prefix + "sync.announceSynchronizationPoint", [&] {
         skipUnless(registered, "the synchronization point was not registered");
         Event event = f.event(f.await(before, "announceSynchronizationPoint", [](const Event & e) {
            return e["label"] == SYNCHRONIZATION_POINT;
         }, _options.waitSeconds));
         checkBytes("user-supplied tag", TAG_SYNC, event["tag"]);
      });
      _steps.step(f.prefix + "sync.federationSynchronized", [&] {
         skipUnless(registered, "the synchronization point was not registered");
         f.rti->synchronizationPointAchieved(widen(SYNCHRONIZATION_POINT), true);
         Event event = f.event(f.await(before, "federationSynchronized", [](const Event & e) {
            return e["label"] == SYNCHRONIZATION_POINT;
         }, _options.waitSeconds));
         check(event["failed"].empty(), "failed-to-synchronize set is [" + event["failed"] + "]");
      });
   }

   void Scenario::synchronize(Federate & a, Federate & b)
   {
      size_t beforeA = a.mark();
      size_t beforeB = b.mark();
      auto labelled = [](const Event & e) { return e["label"] == SYNCHRONIZATION_POINT; };
      bool registered = _steps.step("A.sync.registerFederationSynchronizationPoint", [&] {
         needJoined(a);
         needJoined(b);
         a.rti->registerFederationSynchronizationPoint(widen(SYNCHRONIZATION_POINT), dataOf(TAG_SYNC));
         a.await(beforeA, "synchronizationPointRegistrationSucceeded", labelled, _options.waitSeconds);
      });
      _steps.step("A.sync.announceSynchronizationPoint", [&] {
         skipUnless(registered, "the synchronization point was not registered");
         Event event = a.event(a.await(beforeA, "announceSynchronizationPoint", labelled, _options.waitSeconds));
         checkBytes("user-supplied tag", TAG_SYNC, event["tag"]);
      });
      _steps.step("B.sync.announceSynchronizationPoint", [&] {
         skipUnless(registered, "the synchronization point was not registered");
         Event event = b.event(b.await(beforeB, "announceSynchronizationPoint", labelled, _options.waitSeconds));
         checkBytes("user-supplied tag", TAG_SYNC, event["tag"]);
      });
      _steps.step("B.sync.registrationOfUsedLabelFails", [&] {
         skipUnless(registered, "the synchronization point was not registered");
         size_t before = b.mark();
         b.rti->registerFederationSynchronizationPoint(widen(SYNCHRONIZATION_POINT), dataOf("sync-again"));
         Event event = b.event(b.await(before, "synchronizationPointRegistrationFailed", labelled,
                                       _options.waitSeconds));
         check(event["reason"] == number(hla::SYNCHRONIZATION_POINT_LABEL_NOT_UNIQUE),
               "failure reason is " + event["reason"]);
      });
      _steps.step("A.sync.notSynchronizedBeforeLastAchievement", [&] {
         skipUnless(registered, "the synchronization point was not registered");
         a.rti->synchronizationPointAchieved(widen(SYNCHRONIZATION_POINT), true);
         // Witness: a report requested after the achievement arrives; whatever the RTI had queued for
         // A before it has then been delivered, and Federation Synchronized is not part of it.
         size_t before = a.mark();
         a.rti->listFederationExecutions();
         size_t report = a.await(before, "reportFederationExecutions", [](const Event &) { return true; },
                                 _options.waitSeconds);
         for (size_t i = beforeA; i < report; ++i) {
            check(a.event(i).name != "federationSynchronized",
                  "A was told the federation is synchronized before B achieved the point");
         }
      });
      _steps.step("B.sync.synchronizationPointAchieved", [&] {
         skipUnless(registered, "the synchronization point was not registered");
         b.rti->synchronizationPointAchieved(widen(SYNCHRONIZATION_POINT), true);
      });
      for (Federate * f : {&a, &b}) {
         size_t before = f == &a ? beforeA : beforeB;
         _steps.step(f->prefix + "sync.federationSynchronized", [&] {
            skipUnless(registered, "the synchronization point was not registered");
            Event event = f->event(f->await(before, "federationSynchronized", labelled, _options.waitSeconds));
            check(event["failed"].empty(), "failed-to-synchronize set is [" + event["failed"] + "]");
         });
      }
   }

   // ---------------------------------------------------------------------------------------------
   // --ownership (clause 7), on the attribute Flavor of the object instance A registered
   // ---------------------------------------------------------------------------------------------

   void Scenario::ownership(Federate & a, Federate & b)
   {
      const hla::AttributeHandleSet flavor{a.attributeFlavor};
      const std::string flavorSet = hex(handleBytes(a.attributeFlavor));
      const Bytes newFlavor = bytesOf(hla::HLAinteger32BE(103).encode());
      auto ready = [&] {
         needJoined(a);
         needJoined(b);
         skipUnless(a.instance.isValid() && b.instance.isValid(), "the object instance is not known to both");
      };
      auto onInstance = [&](Federate & f) {
         return [&](const Event & e) { return e["instance"] == handleBytes(f.instance); };
      };
      auto owns = [&](Federate & f) { return f.rti->isAttributeOwnedByFederate(f.instance, f.attributeFlavor); };

      _steps.step("own.setUp", [&] {
         ready();
         // B must publish the attribute to own it; A must subscribe to see what B updates.
         b.rti->publishObjectClassAttributes(b.objectClass, {b.attributeCups, b.attributeFlavor});
         a.rti->subscribeObjectClassAttributes(a.objectClass, {a.attributeCups, a.attributeFlavor});
      });
      _steps.step("own.isAttributeOwnedByFederate", [&] {
         ready();
         check(owns(a), "A does not own the attribute of the instance it registered");
         check(!owns(b), "B owns an attribute it never acquired");
      });
      _steps.step("B.own.informAttributeOwnership", [&] {
         ready();
         size_t before = b.mark();
         b.rti->queryAttributeOwnership(b.instance, flavor);
         Event event = b.event(b.await(before, "informAttributeOwnership", onInstance(b), _options.waitSeconds));
         check(event["attributes"] == flavorSet, "attributes are [" + event["attributes"] + "]");
         checkHandle("owner", a.handle, event["owner"]);
      });

      // Negotiated divestiture, to its end (7.3 to 7.7).
      size_t beforeA = a.mark();
      size_t beforeB = b.mark();
      bool offered = _steps.step("A.own.negotiatedAttributeOwnershipDivestiture", [&] {
         ready();
         a.rti->negotiatedAttributeOwnershipDivestiture(a.instance, flavor, dataOf(TAG_DIVEST));
      });
      _steps.step("B.own.requestAttributeOwnershipAssumption", [&] {
         skipUnless(offered, "A offered nothing");
         Event event = b.event(b.await(beforeB, "requestAttributeOwnershipAssumption", onInstance(b),
                                       _options.waitSeconds));
         check(event["attributes"] == flavorSet, "offered attributes are [" + event["attributes"] + "]");
         checkBytes("user-supplied tag", TAG_DIVEST, event["tag"]);
      });
      bool wanted = _steps.step("B.own.attributeOwnershipAcquisition", [&] {
         skipUnless(offered, "A offered nothing");
         b.rti->attributeOwnershipAcquisition(b.instance, flavor, dataOf(TAG_ACQUIRE));
      });
      _steps.step("A.own.requestDivestitureConfirmation", [&] {
         skipUnless(wanted, "B asked for nothing");
         Event event = a.event(a.await(beforeA, "requestDivestitureConfirmation", onInstance(a),
                                       _options.waitSeconds));
         check(event["attributes"] == flavorSet, "released attributes are [" + event["attributes"] + "]");
         check(owns(a), "A lost the attribute before it confirmed the divestiture");
      });
      bool confirmed = _steps.step("A.own.confirmDivestiture", [&] {
         skipUnless(wanted, "B asked for nothing");
         a.rti->confirmDivestiture(a.instance, flavor, dataOf(TAG_DIVEST));
      });
      bool moved = _steps.step("B.own.attributeOwnershipAcquisitionNotification", [&] {
         skipUnless(confirmed, "A confirmed nothing");
         Event event = b.event(b.await(beforeB, "attributeOwnershipAcquisitionNotification", onInstance(b),
                                       _options.waitSeconds));
         check(event["attributes"] == flavorSet, "secured attributes are [" + event["attributes"] + "]");
         check(owns(b), "B does not own the attribute it was told it acquired");
         check(!owns(a), "A still owns the attribute it divested");
      });

      // The new owner updates, the former owner reflects.
      _steps.step("A.own.reflectAttributeValues", [&] {
         skipUnless(moved, "the ownership did not move");
         size_t before = a.mark();
         hla::AttributeHandleValueMap values;
         values[b.attributeFlavor] = dataOf(newFlavor);
         b.rti->updateAttributeValues(b.instance, values, dataOf(TAG_OWN_UPDATE));
         checkReflected(a, before, b, a.attributeFlavor, ATTRIBUTE_FLAVOR, newFlavor, TAG_OWN_UPDATE);
      });
      _steps.step("A.own.updateOfUnownedAttributeRefused", [&] {
         skipUnless(moved, "the ownership did not move");
         hla::AttributeHandleValueMap values;
         values[a.attributeFlavor] = dataOf(_flavor);
         try {
            a.rti->updateAttributeValues(a.instance, values, dataOf(TAG_OWN_UPDATE));
         } catch (const hla::AttributeNotOwned &) {
            return;
         }
         throw CheckFailed{"A updated an attribute it does not own, without AttributeNotOwned"};
      });

      // A takes the attribute back: the owner is asked to release and does (7.8, 7.11, 7.12).
      beforeA = a.mark();
      beforeB = b.mark();
      bool asked = _steps.step("A.own.attributeOwnershipAcquisition", [&] {
         skipUnless(moved, "the ownership did not move");
         a.rti->attributeOwnershipAcquisition(a.instance, flavor, dataOf(TAG_TAKE_BACK));
      });
      bool releaseAsked = _steps.step("B.own.requestAttributeOwnershipRelease", [&] {
         skipUnless(asked, "A asked for nothing");
         Event event = b.event(b.await(beforeB, "requestAttributeOwnershipRelease", onInstance(b),
                                       _options.waitSeconds));
         check(event["attributes"] == flavorSet, "candidate attributes are [" + event["attributes"] + "]");
         checkBytes("user-supplied tag", TAG_TAKE_BACK, event["tag"]);
      });
      bool released = _steps.step("B.own.attributeOwnershipDivestitureIfWanted", [&] {
         skipUnless(releaseAsked, "B was not asked to release");
         hla::AttributeHandleSet divested;
         b.rti->attributeOwnershipDivestitureIfWanted(b.instance, flavor, hla::VariableLengthData(), divested);
         check(divested == flavor, "the RTI reports " + std::to_string(divested.size()) + " divested attributes");
      });
      _steps.step("A.own.attributeOwnershipAcquisitionNotification", [&] {
         skipUnless(released, "B released nothing");
         Event event = a.event(a.await(beforeA, "attributeOwnershipAcquisitionNotification", onInstance(a),
                                       _options.waitSeconds));
         check(event["attributes"] == flavorSet, "secured attributes are [" + event["attributes"] + "]");
         check(owns(a), "A does not own the attribute it was told it acquired");
         check(!owns(b), "B still owns the attribute it divested");
      });

      // Acquisition If Available of an attribute that is owned (7.9, 7.10).
      _steps.step("B.own.attributeOwnershipUnavailable", [&] {
         ready();
         size_t before = b.mark();
         b.rti->attributeOwnershipAcquisitionIfAvailable(b.instance, flavor, hla::VariableLengthData());
         Event event = b.event(b.await(before, "attributeOwnershipUnavailable", onInstance(b), _options.waitSeconds));
         check(event["attributes"] == flavorSet, "attributes are [" + event["attributes"] + "]");
      });
   }

   // ---------------------------------------------------------------------------------------------
   // --mom (clause 11): the observer looks at the HLAfederate object of the subject
   // ---------------------------------------------------------------------------------------------

   void Scenario::mom(Federate & observer, Federate & subject)
   {
      const std::string prefix = observer.prefix + "mom.";
      hla::ObjectClassHandle federateClass;
      hla::AttributeHandle handleAttribute;
      hla::AttributeHandle nameAttribute;
      hla::AttributeHandle typeAttribute;
      hla::InteractionClassHandle request;
      hla::InteractionClassHandle report;
      hla::ParameterHandle requestFederate;
      hla::ParameterHandle reportFederate;
      hla::ParameterHandle reportClassList;

      bool known = _steps.step(prefix + "handles", [&] {
         needJoined(observer);
         federateClass = observer.rti->getObjectClassHandle(widen(MOM_FEDERATE_CLASS));
         handleAttribute = observer.rti->getAttributeHandle(federateClass, L"HLAfederateHandle");
         nameAttribute = observer.rti->getAttributeHandle(federateClass, L"HLAfederateName");
         typeAttribute = observer.rti->getAttributeHandle(federateClass, L"HLAfederateType");
         request = observer.rti->getInteractionClassHandle(widen(MOM_REQUEST));
         report = observer.rti->getInteractionClassHandle(widen(MOM_REPORT));
         requestFederate = observer.rti->getParameterHandle(request, L"HLAfederate");
         reportFederate = observer.rti->getParameterHandle(report, L"HLAfederate");
         reportClassList = observer.rti->getParameterHandle(report, L"HLAinteractionClassList");
         checkHandle("HLAfederate of the report class", requestFederate, handleBytes(reportFederate));
      });

      size_t subscribed = 0;
      bool isSubscribed = _steps.step(prefix + "subscribeObjectClassAttributes", [&] {
         skipUnless(known, "no MOM handles");
         subscribed = observer.mark();
         observer.rti->subscribeObjectClassAttributes(federateClass, {handleAttribute, nameAttribute, typeAttribute});
      });
      std::set<Bytes> instances;
      _steps.step(prefix + "discoverObjectInstance", [&] {
         skipUnless(isSubscribed, "the MOM subscription failed");
         // One HLAfederate object instance per joined federate (11.4.1).
         size_t expected = 0;
         for (auto & f : _federates) {
            expected += f->joined ? 1 : 0;
         }
         observer.await(subscribed, "discoverObjectInstance", [&](const Event & e) {
            if (e["class"] == handleBytes(federateClass)) {
               instances.insert(e["instance"]);
            }
            return instances.size() >= expected;
         }, _options.waitSeconds);
         line("INFO " + prefix + "discoverObjectInstance instances=" + showSet(instances));
      });

      size_t asked = 0;
      bool wasAsked = _steps.step(prefix + "requestAttributeValueUpdate", [&] {
         skipUnless(isSubscribed, "the MOM subscription failed");
         asked = observer.mark();
         observer.rti->requestAttributeValueUpdate(
               federateClass, {handleAttribute, nameAttribute, typeAttribute}, dataOf(TAG_MOM_UPDATE));
      });
      _steps.step(prefix + "reflectAttributeValues", [&] {
         skipUnless(wasAsked, "the MOM values were not requested");
         // The values of one instance may come in several reflections: collect them per instance until
         // the instance of the subject is complete.
         std::map<Bytes, std::map<std::string, Bytes>> values;
         Bytes subjectInstance;
         observer.await(subscribed, "reflectAttributeValues", [&](const Event & e) {
            if (instances.count(e["instance"]) == 0) {
               return false;
            }
            auto & mine = values[e["instance"]];
            for (const auto & attribute : {key(handleAttribute), key(nameAttribute), key(typeAttribute)}) {
               if (e.has(attribute)) {
                  mine[attribute] = e[attribute];
               }
            }
            if (mine.size() == 3 && unwrapHandle("HLAfederateHandle", mine[key(handleAttribute)])
                                    == handleBytes(subject.handle)) {
               subjectInstance = e["instance"];
               return true;
            }
            return false;
         }, _options.waitSeconds);
         auto & mine = values[subjectInstance];
         // The decoded octets must also be a handle the client accepts and the RTI knows.
         hla::FederateHandle decoded = observer.rti->decodeFederateHandle(
               dataOf(unwrapHandle("HLAfederateHandle", mine[key(handleAttribute)])));
         std::string name = unicodeString("HLAfederateName", mine[key(nameAttribute)]);
         std::string type = unicodeString("HLAfederateType", mine[key(typeAttribute)]);
         line("INFO " + prefix + "reflectAttributeValues instance=" + hex(subjectInstance) + " HLAfederateHandle="
              + hex(handleBytes(decoded)) + " HLAfederateName=" + quote(name) + " HLAfederateType=" + quote(type));
         check(decoded == subject.handle, "the decoded federate handle is not the handle of " + subject.name);
         check(name == subject.name, "HLAfederateName is " + quote(name) + ", expected " + quote(subject.name));
         check(type == FEDERATE_TYPE, "HLAfederateType is " + quote(type) + ", expected " + quote(FEDERATE_TYPE));
         check(narrow(observer.rti->getFederateName(decoded)) == subject.name,
               "Get Federate Name of the decoded handle is "
               + quote(narrow(observer.rti->getFederateName(decoded))));
      });

      bool declared = _steps.step(prefix + "publishAndSubscribeInteractions", [&] {
         skipUnless(known, "no MOM handles");
         observer.rti->publishInteractionClass(request);
         observer.rti->subscribeInteractionClass(report);
      });
      size_t sent = 0;
      bool wasSent = _steps.step(prefix + "sendInteraction", [&] {
         skipUnless(declared, "the MOM interaction classes were not declared");
         sent = observer.mark();
         hla::ParameterHandleValueMap values;
         values[requestFederate] = dataOf(wrapHandle(handleBytes(subject.handle)));
         observer.rti->sendInteraction(request, values, dataOf(TAG_MOM_REQUEST));
      });
      _steps.step(prefix + "receiveInteraction", [&] {
         skipUnless(wasSent, "the MOM request was not sent");
         Event event = observer.event(observer.await(sent, "receiveInteraction", [&](const Event & e) {
            return e["class"] == handleBytes(report);
         }, _options.waitSeconds));
         check(event.has(key(reportFederate)) && event.has(key(reportClassList)), "the report lacks a parameter");
         checkHandle("HLAfederate of the report", subject.handle,
                     unwrapHandle("HLAfederate", event[key(reportFederate)]));
         std::set<Bytes> reported = unwrapHandleList("HLAinteractionClassList", event[key(reportClassList)]);
         // What the subject publishes at this point of the scenario.
         std::set<Bytes> expected{handleBytes(subject.interactionClass)};
         if (&observer == &subject) {
            expected.insert(handleBytes(request));
         }
         line("INFO " + prefix + "receiveInteraction HLAinteractionClassList=" + showSet(reported));
         check(reported == expected, "the report lists " + showSet(reported) + ", expected " + showSet(expected));
         for (const auto & handle : reported) {
            // Each entry must be a handle the client can hand back to the RTI.
            observer.rti->getInteractionClassName(observer.rti->decodeInteractionClassHandle(dataOf(handle)));
         }
      });
   }
}
