package microrti.interop;

import hla.rti1516_2025.FederateAmbassador;

import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Parameter;
import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.List;
import java.util.function.Predicate;

/**
 * A federate ambassador that prints and records every callback it receives.
 *
 * <p>It is a dynamic proxy of the standard {@link FederateAmbassador} interface, so no callback can be
 * forgotten: whatever the RTI invokes becomes one {@code CALLBACK} line and one {@link Event}.
 */
final class CallbackLog implements InvocationHandler {

   /** One received callback. Arguments are positional, in the order of the standard Java API. */
   static final class Event {
      final String name;
      final Object[] args;

      Event(String name, Object[] args) {
         this.name = name;
         this.args = args;
      }
   }

   private final String label;
   private final List<Event> events = new ArrayList<>();

   CallbackLog(String label) {
      this.label = label;
   }

   FederateAmbassador ambassador() {
      return (FederateAmbassador) Proxy.newProxyInstance(
            FederateAmbassador.class.getClassLoader(), new Class<?>[] {FederateAmbassador.class}, this);
   }

   @Override
   public Object invoke(Object proxy, Method method, Object[] args) {
      if (method.getDeclaringClass() == Object.class) {
         switch (method.getName()) {
            case "equals":
               return proxy == args[0];
            case "hashCode":
               return System.identityHashCode(proxy);
            default:
               return "CallbackLog(" + label + ")";
         }
      }
      Object[] values = args == null ? new Object[0] : args;
      StringBuilder record = new StringBuilder("CALLBACK ");
      if (!label.isEmpty()) {
         record.append(label).append(' ');
      }
      record.append(method.getName());
      Parameter[] parameters = method.getParameters();
      for (int i = 0; i < values.length; i++) {
         record.append(' ').append(parameters[i].getName()).append('=').append(Fmt.value(values[i]));
      }
      synchronized (this) {
         events.add(new Event(method.getName(), values));
         notifyAll();
      }
      Out.line(record.toString());
      return null;
   }

   synchronized int size() {
      return events.size();
   }

   /** The first callback of that name at or after position {@code from} that passes the test. */
   synchronized Event find(int from, String name, Predicate<Event> test) {
      for (int i = from; i < events.size(); i++) {
         Event event = events.get(i);
         if (event.name.equals(name) && test.test(event)) {
            return event;
         }
      }
      return null;
   }

   /** Position of an event in the order of arrival, or -1. */
   synchronized int indexOf(Event event) {
      return events.indexOf(event);
   }

   /** Waits until a callback arrives or the time is over (used with the IMMEDIATE callback model). */
   synchronized void awaitChange(int seen, long millis) throws InterruptedException {
      if (events.size() == seen) {
         wait(millis);
      }
   }
}
