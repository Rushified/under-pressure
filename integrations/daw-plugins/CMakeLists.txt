# Under Pressure DAW plugins: shared engine + CLAP (all platforms) + VST3 (Steinberg SDK) + Audio Unit (macOS).
#   Linux / Windows / macOS CLAP:   cmake -B build -DCMAKE_BUILD_TYPE=Release && cmake --build build
#   + VST3:                         -DUPA_BUILD_VST3=ON -DVST3_SDK_ROOT=/path/to/vst3sdk
#   + Audio Unit (macOS, Xcode):    -G Xcode -DUPA_BUILD_AU=ON
# The C SDK (../../sdk/c) is added as a subdirectory and provides UnderPressure::underpressure.
cmake_minimum_required(VERSION 3.20)
project(UnderPressurePlugins VERSION 2.4.0 LANGUAGES C)

option(UPA_BUILD_CLAP "Build UnderPressurePlayer.clap" ON)
option(UPA_BUILD_CLAP_TEST "Build the CLAP host test harness (Linux/glibc)" ON)
option(UPA_BUILD_VST3 "Build the VST3 plugin (needs VST3_SDK_ROOT)" OFF)
option(UPA_BUILD_AU "Build the Audio Unit (macOS only)" OFF)
set(VST3_SDK_ROOT "" CACHE PATH "Steinberg VST3 SDK checkout (git clone --recursive https://github.com/steinbergmedia/vst3sdk)")

set(UPA_SDK_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
add_subdirectory(${CMAKE_CURRENT_SOURCE_DIR}/../../sdk/c ${CMAKE_CURRENT_BINARY_DIR}/upa_sdk)
set(CMAKE_POSITION_INDEPENDENT_CODE ON)

add_library(upa_daw_engine STATIC core/upa_daw_engine.c)
target_include_directories(upa_daw_engine PUBLIC core)
target_compile_features(upa_daw_engine PUBLIC c_std_11)
target_link_libraries(upa_daw_engine PUBLIC UnderPressure::underpressure)
if(NOT MSVC)
  target_compile_options(upa_daw_engine PRIVATE -Wall -Wextra -Wpedantic)
endif()

if(UPA_BUILD_CLAP)
  add_library(UnderPressurePlayer_clap MODULE clap/upa_clap_plugin.c)
  target_include_directories(UnderPressurePlayer_clap PRIVATE clap clap/third_party/clap/include)
  target_link_libraries(UnderPressurePlayer_clap PRIVATE upa_daw_engine)
  set_target_properties(UnderPressurePlayer_clap PROPERTIES OUTPUT_NAME UnderPressurePlayer PREFIX "" SUFFIX ".clap" C_VISIBILITY_PRESET hidden)
  if(APPLE)
    set_target_properties(UnderPressurePlayer_clap PROPERTIES BUNDLE TRUE BUNDLE_EXTENSION clap MACOSX_BUNDLE_GUI_IDENTIFIER com.underpressure.player.clap)
  elseif(UNIX)
    target_link_options(UnderPressurePlayer_clap PRIVATE -Wl,--exclude-libs,ALL -Wl,-z,defs)
  endif()
  if(UPA_BUILD_CLAP_TEST AND UNIX AND NOT APPLE)
    add_executable(clap_host_test clap/test/clap_host_test.c)
    target_include_directories(clap_host_test PRIVATE clap clap/third_party/clap/include)
    target_link_libraries(clap_host_test PRIVATE UnderPressure::underpressure)
    target_link_options(clap_host_test PRIVATE -rdynamic)
    enable_testing()
    add_test(NAME clap_host_test COMMAND clap_host_test $<TARGET_FILE:UnderPressurePlayer_clap>
      ${CMAKE_CURRENT_SOURCE_DIR}/../../docs/samples/spatial_orbit_demo.upa
      ${CMAKE_CURRENT_SOURCE_DIR}/../../docs/samples/wtc_studio_11ch_24_96.upa)
  endif()
endif()

if(UPA_BUILD_VST3)
  enable_language(CXX)
  if(NOT EXISTS "${VST3_SDK_ROOT}/CMakeLists.txt")
    message(FATAL_ERROR "Set VST3_SDK_ROOT to a vst3sdk checkout")
  endif()
  set(SMTG_ENABLE_VST3_PLUGIN_EXAMPLES OFF CACHE BOOL "" FORCE)
  set(SMTG_ENABLE_VST3_HOSTING_EXAMPLES OFF CACHE BOOL "" FORCE)
  set(SMTG_ENABLE_VSTGUI_SUPPORT OFF CACHE BOOL "" FORCE)
  add_subdirectory(${VST3_SDK_ROOT} ${CMAKE_CURRENT_BINARY_DIR}/vst3sdk)
  smtg_enable_vst3_sdk()
  smtg_add_vst3plugin(UnderPressurePlayer vst3/UnderPressurePlayerVST3.cpp vst3/UnderPressurePlayerVST3.h)
  target_compile_features(UnderPressurePlayer PRIVATE cxx_std_17)
  target_link_libraries(UnderPressurePlayer PRIVATE sdk upa_daw_engine)
endif()

if(UPA_BUILD_AU)
  if(NOT APPLE)
    message(FATAL_ERROR "Audio Units build on macOS only")
  endif()
  enable_language(CXX OBJCXX)
  add_library(UnderPressurePlayer_au MODULE au/UnderPressurePlayerAU.mm au/UnderPressurePlayerAUFactory.mm)
  target_link_libraries(UnderPressurePlayer_au PRIVATE upa_daw_engine "-framework AudioToolbox" "-framework AVFoundation" "-framework CoreAudio" "-framework Foundation")
  target_compile_options(UnderPressurePlayer_au PRIVATE -fobjc-arc)
  set_target_properties(UnderPressurePlayer_au PROPERTIES OUTPUT_NAME UnderPressurePlayer BUNDLE TRUE BUNDLE_EXTENSION component
    MACOSX_BUNDLE_INFO_PLIST ${CMAKE_CURRENT_SOURCE_DIR}/au/Info.plist.in)
endif()
