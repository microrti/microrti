# Builds the test federate of this harness against MicroRTI for C++, in place of the third-party client. Used
# by run-microrti-cpp.sh.
#
#   cmake -S . -B <build dir> -DMICRORTI_CPP_SOURCE=<checkout of microrti-cpp> [-DMICRORTI_CORE_LIBRARY=<core>]
#   cmake -S . -B <build dir> -DCMAKE_PREFIX_PATH=<installed package>
cmake_minimum_required(VERSION 3.19)
project(microrti_interop_cpp LANGUAGES CXX)

set(MICRORTI_CPP_SOURCE "" CACHE PATH "A checkout of microrti-cpp; empty: find_package(MicroRTI)")
if (NOT CMAKE_BUILD_TYPE)
   set(CMAKE_BUILD_TYPE Release)
endif ()

find_package(Threads REQUIRED)
if (MICRORTI_CPP_SOURCE)
   add_subdirectory("${MICRORTI_CPP_SOURCE}" microrti-cpp EXCLUDE_FROM_ALL)
else ()
   find_package(MicroRTI CONFIG REQUIRED)
endif ()

add_executable(interop-federate ../src/main.cpp ../src/harness.cpp ../src/scenario.cpp)
set_target_properties(interop-federate PROPERTIES CXX_STANDARD 14 CXX_STANDARD_REQUIRED ON CXX_EXTENSIONS OFF)
if (MSVC)
   target_compile_options(interop-federate PRIVATE /W4 /WX /utf-8)
else ()
   target_compile_options(interop-federate PRIVATE -Wall -Wextra -Werror)
endif ()
target_link_libraries(interop-federate PRIVATE
   MicroRTI::rti MicroRTI::fedtime MicroRTI::authorizer Threads::Threads)
