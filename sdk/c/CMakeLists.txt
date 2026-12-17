# Under Pressure C SDK.  Builds libunderpressure_sdk with cargo and exposes the imported target UnderPressure::underpressure.
#   cmake -S sdk/c -B sdk/c/cmake-build -DCMAKE_BUILD_TYPE=Release && cmake --build sdk/c/cmake-build && cmake --install sdk/c/cmake-build --prefix /usr/local
# Consumers:   find_package(UnderPressure 1.2 REQUIRED)   target_link_libraries(app PRIVATE UnderPressure::underpressure)
# or in-tree:  add_subdirectory(path/to/sdk/c)          (same target name)
cmake_minimum_required(VERSION 3.16)
project(UnderPressureSDK VERSION 2.3.1 LANGUAGES C)

option(UPA_SDK_BUILD_EXAMPLES "Build the C examples" ON)
set(UPA_SDK_PREBUILT_LIB "" CACHE FILEPATH "Use an already built libunderpressure_sdk.a instead of running cargo")

set(UPA_SDK_ROOT ${CMAKE_CURRENT_SOURCE_DIR}/..)
if(UPA_SDK_PREBUILT_LIB)
  set(UPA_SDK_LIB ${UPA_SDK_PREBUILT_LIB})
  add_custom_target(underpressure_sdk_cargo)
else()
  find_program(CARGO cargo REQUIRED)
  set(UPA_SDK_LIB ${UPA_SDK_ROOT}/target/release/${CMAKE_STATIC_LIBRARY_PREFIX}underpressure_sdk${CMAKE_STATIC_LIBRARY_SUFFIX})
  add_custom_command(OUTPUT ${UPA_SDK_LIB}
    COMMAND ${CARGO} build --release -p underpressure-sdk-c
    WORKING_DIRECTORY ${UPA_SDK_ROOT}
    COMMENT "cargo build libunderpressure_sdk" USES_TERMINAL)
  add_custom_target(underpressure_sdk_cargo DEPENDS ${UPA_SDK_LIB})
endif()

add_library(underpressure STATIC IMPORTED GLOBAL)
set_target_properties(underpressure PROPERTIES IMPORTED_LOCATION ${UPA_SDK_LIB}
  INTERFACE_INCLUDE_DIRECTORIES ${CMAKE_CURRENT_SOURCE_DIR}/include)
add_dependencies(underpressure underpressure_sdk_cargo)
find_package(Threads REQUIRED)
set(UPA_SDK_SYSLIBS Threads::Threads ${CMAKE_DL_LIBS})
if(UNIX AND NOT APPLE)
  list(APPEND UPA_SDK_SYSLIBS m)
elseif(APPLE)
  list(APPEND UPA_SDK_SYSLIBS "-framework CoreFoundation" "-framework Security")
elseif(WIN32)
  list(APPEND UPA_SDK_SYSLIBS ws2_32 userenv bcrypt ntdll)
endif()
set_property(TARGET underpressure PROPERTY INTERFACE_LINK_LIBRARIES "${UPA_SDK_SYSLIBS}")
add_library(UnderPressure::underpressure ALIAS underpressure)

if(UPA_SDK_BUILD_EXAMPLES)
  foreach(ex decode_wav selective_stream inspect_spatial)
    add_executable(${ex} examples/${ex}.c)
    target_compile_features(${ex} PRIVATE c_std_11)
    target_link_libraries(${ex} PRIVATE UnderPressure::underpressure)
  endforeach()
endif()

# ---- install: lib + headers + pkg-config + CMake package ----
include(GNUInstallDirs)
include(CMakePackageConfigHelpers)
install(FILES ${UPA_SDK_LIB} DESTINATION ${CMAKE_INSTALL_LIBDIR})
install(FILES include/underpressure.h include/underpressure_sdk.h DESTINATION ${CMAKE_INSTALL_INCLUDEDIR})
set(prefix ${CMAKE_INSTALL_PREFIX})
set(VERSION ${PROJECT_VERSION})
configure_file(underpressure.pc.in ${CMAKE_CURRENT_BINARY_DIR}/underpressure.pc @ONLY)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/underpressure.pc DESTINATION ${CMAKE_INSTALL_LIBDIR}/pkgconfig)
file(WRITE ${CMAKE_CURRENT_BINARY_DIR}/UnderPressureConfig.cmake [=[
include(CMakeFindDependencyMacro)
find_dependency(Threads)
get_filename_component(_upa_prefix "${CMAKE_CURRENT_LIST_DIR}/../../.." ABSOLUTE)
if(NOT TARGET UnderPressure::underpressure)
  add_library(UnderPressure::underpressure STATIC IMPORTED)
  find_library(_upa_lib underpressure_sdk PATHS "${_upa_prefix}/lib" "${_upa_prefix}/lib64" NO_DEFAULT_PATH REQUIRED)
  set(_upa_sys Threads::Threads ${CMAKE_DL_LIBS})
  if(UNIX AND NOT APPLE)
    list(APPEND _upa_sys m)
  elseif(APPLE)
    list(APPEND _upa_sys "-framework CoreFoundation" "-framework Security")
  elseif(WIN32)
    list(APPEND _upa_sys ws2_32 userenv bcrypt ntdll)
  endif()
  set_target_properties(UnderPressure::underpressure PROPERTIES IMPORTED_LOCATION "${_upa_lib}"
    INTERFACE_INCLUDE_DIRECTORIES "${_upa_prefix}/include" INTERFACE_LINK_LIBRARIES "${_upa_sys}")
endif()
]=])
write_basic_package_version_file(${CMAKE_CURRENT_BINARY_DIR}/UnderPressureConfigVersion.cmake VERSION ${PROJECT_VERSION} COMPATIBILITY SameMajorVersion)
install(FILES ${CMAKE_CURRENT_BINARY_DIR}/UnderPressureConfig.cmake ${CMAKE_CURRENT_BINARY_DIR}/UnderPressureConfigVersion.cmake
  DESTINATION ${CMAKE_INSTALL_LIBDIR}/cmake/UnderPressure)
