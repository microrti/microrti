package microrti.interop;

import hla.rti1516_2025.FederationExecutionInformation;
import hla.rti1516_2025.FederationExecutionMemberInformation;
import hla.rti1516_2025.time.HLAfloat64Interval;
import hla.rti1516_2025.time.HLAfloat64Time;
import hla.rti1516_2025.time.HLAinteger64Interval;
import hla.rti1516_2025.time.HLAinteger64Time;

import java.lang.reflect.Method;
import java.util.ArrayList;
import java.util.Collection;
import java.util.Collections;
import java.util.List;
import java.util.Map;

/** One-line, deterministic text forms of the values that travel through the HLA API. */
final class Fmt {
   private Fmt() {
   }

   static String hex(byte[] bytes) {
      StringBuilder text = new StringBuilder(bytes.length * 2);
      for (byte b : bytes) {
         text.append(Character.forDigit((b >> 4) & 0xF, 16)).append(Character.forDigit(b & 0xF, 16));
      }
      return text.toString();
   }

   /** Text without line breaks, so that one record stays one line. */
   static String oneLine(String text) {
      return text == null ? "" : text.replaceAll("\\s+", " ").trim();
   }

   static String quote(String text) {
      return '"' + oneLine(text).replace("\\", "\\\\").replace("\"", "\\\"") + '"';
   }

   /**
    * The opaque bytes of a handle, exactly what the client library puts on the wire for it (12.13.3.3 c),
    * or {@code null} when the object is not a handle or cannot be encoded (a conveyed region).
    */
   static byte[] handleBytes(Object value) {
      Class<?> kind = handleKind(value);
      if (kind == null) {
         return null;
      }
      try {
         Method length = kind.getMethod("encodedLength");
         Method encode = kind.getMethod("encode", byte[].class, int.class);
         byte[] buffer = new byte[(Integer) length.invoke(value)];
         encode.invoke(value, buffer, 0);
         return buffer;
      } catch (ReflectiveOperationException | RuntimeException e) {
         return null;
      }
   }

   /** The HLA handle interface (ObjectClassHandle, FederateHandle...) an object implements, if any. */
   private static Class<?> handleKind(Object value) {
      for (Class<?> type = value.getClass(); type != null; type = type.getSuperclass()) {
         for (Class<?> candidate : type.getInterfaces()) {
            if (candidate.getName().startsWith("hla.rti1516_2025.") && candidate.getSimpleName().endsWith("Handle")) {
               return candidate;
            }
         }
      }
      return null;
   }

   static String value(Object value) {
      if (value == null) {
         return "null";
      }
      if (value instanceof byte[]) {
         return "0x" + hex((byte[]) value);
      }
      if (value instanceof String) {
         return quote((String) value);
      }
      if (value instanceof HLAfloat64Time) {
         return "time(" + ((HLAfloat64Time) value).getValue() + ")";
      }
      if (value instanceof HLAinteger64Time) {
         return "time(" + ((HLAinteger64Time) value).getValue() + ")";
      }
      if (value instanceof HLAfloat64Interval) {
         return "interval(" + ((HLAfloat64Interval) value).getValue() + ")";
      }
      if (value instanceof HLAinteger64Interval) {
         return "interval(" + ((HLAinteger64Interval) value).getValue() + ")";
      }
      if (value instanceof FederationExecutionInformation) {
         FederationExecutionInformation info = (FederationExecutionInformation) value;
         return "{name=" + quote(info.federationExecutionName) + ",time="
               + quote(info.logicalTimeImplementationName) + "}";
      }
      if (value instanceof FederationExecutionMemberInformation) {
         FederationExecutionMemberInformation info = (FederationExecutionMemberInformation) value;
         return "{name=" + quote(info.federateName) + ",type=" + quote(info.federateType) + "}";
      }
      if (value instanceof Map) {
         List<String> entries = new ArrayList<>();
         for (Map.Entry<?, ?> entry : ((Map<?, ?>) value).entrySet()) {
            entries.add(value(entry.getKey()) + "=" + value(entry.getValue()));
         }
         Collections.sort(entries);
         return "{" + String.join(",", entries) + "}";
      }
      if (value instanceof Collection) {
         List<String> items = new ArrayList<>();
         for (Object item : (Collection<?>) value) {
            items.add(value(item));
         }
         Collections.sort(items);
         return "[" + String.join(",", items) + "]";
      }
      if (value instanceof Object[]) {
         List<String> items = new ArrayList<>();
         for (Object item : (Object[]) value) {
            items.add(value(item));
         }
         return "[" + String.join(",", items) + "]";
      }
      Class<?> kind = handleKind(value);
      if (kind != null) {
         byte[] bytes = handleBytes(value);
         return kind.getSimpleName() + "(" + (bytes == null ? oneLine(String.valueOf(value)) : hex(bytes)) + ")";
      }
      return oneLine(String.valueOf(value));
   }
}
