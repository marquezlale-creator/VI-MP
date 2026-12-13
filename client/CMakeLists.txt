# vimp.asi: build against a built ViceHook (larp-support branch of ACDevkit/vicehook).
#   cmake -S client -B build/client -A x64 -DVICEHOOK_DIR=C:/vicehook
#   cmake --build build/client --config Release
cmake_minimum_required(VERSION 3.21)
project(vimp C CXX RC)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded")
add_compile_definitions(NOMINMAX WIN32_LEAN_AND_MEAN _CRT_SECURE_NO_WARNINGS)
# The commit this vimp.asi comes from, for its log's first lines (taken when cmake configures).
execute_process(COMMAND git rev-parse --short HEAD WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}
                OUTPUT_VARIABLE VIMP_COMMIT OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
execute_process(COMMAND git status --porcelain --untracked-files=no WORKING_DIRECTORY ${CMAKE_CURRENT_SOURCE_DIR}
                OUTPUT_VARIABLE VIMP_DIRTY OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
if(NOT VIMP_COMMIT)
  set(VIMP_COMMIT "unknown")
endif()
if(VIMP_DIRTY)
  set(VIMP_COMMIT "${VIMP_COMMIT}+changes")
endif()
add_compile_definitions(VIMP_COMMIT="${VIMP_COMMIT}")

# Optional: dev=1 and observe=1 ini defaults (mirror still off). Official builds leave OFF; sync testing: -DVIMP_TEST_BUILD=ON
option(VIMP_TEST_BUILD "When ON, dev and observe default to 1 in vimp.ini if unset" OFF)
if(VIMP_TEST_BUILD)
  add_compile_definitions(VIMP_TEST_BUILD=1)
endif()

# vimp.asi's version resource (version.rc.in), from cli/Cargo.toml's version: the one the release is tagged with.
file(STRINGS "${CMAKE_CURRENT_SOURCE_DIR}/../cli/Cargo.toml" VIMP_VERSION_LINE REGEX "^version *= *\"[^\"]+\"" LIMIT_COUNT 1)
string(REGEX REPLACE "^version *= *\"([^\"]+)\".*" "\\1" VIMP_VERSION "${VIMP_VERSION_LINE}")
if(NOT VIMP_VERSION MATCHES "^([0-9]+)\\.([0-9]+)\\.([0-9]+)")
  message(FATAL_ERROR "no version in cli/Cargo.toml")
endif()
set(VIMP_VERSION_COMMA "${CMAKE_MATCH_1},${CMAKE_MATCH_2},${CMAKE_MATCH_3},0")
if(VIMP_VERSION MATCHES "-")
  set(VIMP_VERSION_FLAGS "0x2L")  # VS_FF_PRERELEASE
else()
  set(VIMP_VERSION_FLAGS "0x0L")
endif()
configure_file(version.rc.in "${CMAKE_CURRENT_BINARY_DIR}/gen/version.rc" @ONLY)

set(VICEHOOK_DIR "" CACHE PATH "ViceHook source folder (with sdk/inc and build/Release/ViceHook.lib)")
if(NOT EXISTS "${VICEHOOK_DIR}/sdk/inc/main.h")
  message(FATAL_ERROR "set -DVICEHOOK_DIR to the ViceHook source folder")
endif()
find_library(VICEHOOK_LIB ViceHook PATHS "${VICEHOOK_DIR}/build/Release" "${VICEHOOK_DIR}/build" NO_DEFAULT_PATH REQUIRED)

# The resources' client scripts run on CfxLua (MIT): Lua 5.4 with FiveM's syntax and vectors, the
# `luaglm-548` branch of citizenfx/lua, built with FiveM's options (as third_party/mlua-sys/build does
# for the server). It is C++; cfxlua_c.cpp gives its API C linkage.
set(CFXLUA_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../third_party/cfxlua")
add_library(lua54 STATIC "${CFXLUA_DIR}/cfxlua_c.cpp")
target_include_directories(lua54 PUBLIC "${CFXLUA_DIR}")
target_include_directories(lua54 PRIVATE "${CFXLUA_DIR}/libs/glm")
target_compile_definitions(lua54 PUBLIC LUA_USE_LONGJMP LUA_COMPAT_MATHLIB LUA_SANDBOX LUA_C99_MATHLIB
  GRIT_POWER_COMPOUND GRIT_POWER_INTABLE GRIT_POWER_TABINIT GRIT_POWER_SAFENAV GRIT_POWER_CCOMMENT GRIT_POWER_DEFER_OLD
  GRIT_POWER_JOAAT GRIT_POWER_EACH GRIT_POWER_WOW GRIT_POWER_CHRONO GRIT_COMPAT_IPAIRS GRIT_POWER_BLOB)
target_compile_definitions(lua54 PRIVATE MAKE_LIB GLM_ENABLE_EXPERIMENTAL GLM_FORCE_INLINE GLM_FORCE_Z_UP
  GLM_FORCE_DEFAULT_ALIGNED_GENTYPES GLM_FORCE_SSE2)
target_compile_options(lua54 PRIVATE /W0 /bigobj /EHsc)

# The scripts' preludes are the server's (server/src/prelude.lua, then prelude_compat.lua), each
# embedded as a string: kPreludeLua and kPreludeCompatLua.
function(embed_lua SRC NAME VAR)
  set(OUT_H "${CMAKE_CURRENT_BINARY_DIR}/gen/${NAME}.h")
  file(READ "${SRC}" TEXT)
  string(LENGTH "${TEXT}" LEN)
  set(OUT "// Generated from ${SRC} by CMake. Do not edit.
#pragma once
static const char ${VAR}[] =
")
  set(POS 0)
  while(POS LESS LEN)
    string(SUBSTRING "${TEXT}" ${POS} 8000 PIECE)
    string(APPEND OUT "R\"VIMPLUA(${PIECE})VIMPLUA\"
")
    math(EXPR POS "${POS} + 8000")
  endwhile()
  string(APPEND OUT ";
")
  file(WRITE "${OUT_H}.tmp" "${OUT}")
  configure_file("${OUT_H}.tmp" "${OUT_H}" COPYONLY)
  set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${SRC}")
endfunction()
embed_lua("${CMAKE_CURRENT_SOURCE_DIR}/../server/src/prelude.lua" prelude_lua kPreludeLua)
embed_lua("${CMAKE_CURRENT_SOURCE_DIR}/../server/src/prelude_compat.lua" prelude_compat_lua kPreludeCompatLua)

# libopus (BSD-3-Clause) for the voice chat, built from source: tools/fetch-opus.ps1 puts it in
# third_party/opus.
set(OPUS_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../third_party/opus" CACHE PATH "libopus 1.5 source folder")
if(NOT EXISTS "${OPUS_DIR}/include/opus.h")
  message(FATAL_ERROR "libopus not found in ${OPUS_DIR}: run tools/fetch-opus.ps1 (or set -DOPUS_DIR)")
endif()
set(OPUS_BUILD_SHARED_LIBRARY OFF CACHE BOOL "" FORCE)
set(OPUS_BUILD_TESTING OFF CACHE BOOL "" FORCE)
set(OPUS_BUILD_PROGRAMS OFF CACHE BOOL "" FORCE)
set(OPUS_INSTALL_PKG_CONFIG_MODULE OFF CACHE BOOL "" FORCE)
set(OPUS_INSTALL_CMAKE_CONFIG_MODULE OFF CACHE BOOL "" FORCE)
set(OPUS_STATIC_RUNTIME ON CACHE BOOL "" FORCE)
add_subdirectory("${OPUS_DIR}" opus EXCLUDE_FROM_ALL)

# Orson Peters' ed25519 (third_party/ed25519, zlib): the player's key (identity.h).
set(ED25519_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../third_party/ed25519")
add_library(ed25519 STATIC "${ED25519_DIR}/fe.c" "${ED25519_DIR}/ge.c" "${ED25519_DIR}/keypair.c" "${ED25519_DIR}/sc.c"
            "${ED25519_DIR}/sha512.c" "${ED25519_DIR}/sign.c" "${ED25519_DIR}/verify.c")
target_include_directories(ed25519 PUBLIC "${ED25519_DIR}")

add_library(vimp SHARED vimp.cpp scripts.cpp script_sandbox.cpp nui.cpp native_prompts.cpp voice.cpp ui_fonts.rc
            "${CMAKE_CURRENT_BINARY_DIR}/gen/version.rc")
target_include_directories(vimp PRIVATE "${VICEHOOK_DIR}/sdk/inc" "${CMAKE_CURRENT_BINARY_DIR}/gen")
target_link_libraries(vimp PRIVATE "${VICEHOOK_LIB}" ws2_32 lua54 opus winmm bcrypt ed25519)
target_compile_options(vimp PRIVATE /W4 /EHsc /utf-8)
target_compile_definitions(vimp PRIVATE VIMP_VERSION_STR="${VIMP_VERSION}")
set_target_properties(vimp PROPERTIES SUFFIX ".asi")

# wire_test: the C++ protocol (wire.h) against a real vimp-server, no game (see wire_test.cpp).
add_executable(wire_test wire_test.cpp)
target_link_libraries(wire_test PRIVATE ws2_32)
target_compile_options(wire_test PRIVATE /W4 /EHsc /utf-8)

# follow_test: replays a recording through follow.h (how a remote ped follows its poses), no game.
add_executable(follow_test follow_test.cpp)
target_compile_options(follow_test PRIVATE /W4 /EHsc /utf-8)

# interp_test: interp.h (the curve a copy is drawn on between poses) against a recorded walk, no game.
add_executable(interp_test interp_test.cpp)
target_compile_options(interp_test PRIVATE /W4 /EHsc /utf-8)

# netlost_test: netlost.h (the connection-lost box and its countdown), no game.
add_executable(netlost_test netlost_test.cpp)
target_compile_options(netlost_test PRIVATE /W4 /EHsc /utf-8)

# anim_test: the animation sync's pure decisions (anim.h: motion, jumps, getting in and out, seats, wire data), no game.
add_executable(anim_test anim_test.cpp)
target_compile_options(anim_test PRIVATE /W4 /EHsc /utf-8)

# jitter_test: the adaptive playback delay and the clock slew (jitter.h) over a simulated network, no game.
add_executable(jitter_test jitter_test.cpp)
target_compile_options(jitter_test PRIVATE /W4 /EHsc /utf-8)

# pending_test: the game's pending vehicle table and reference pool as pending.h reads them, no game.
add_executable(pending_test pending_test.cpp)
target_compile_options(pending_test PRIVATE /W4 /EHsc /utf-8)

# logup_test: our log cut into pieces of whole lines and sent within the rate (logup.h), no game.
add_executable(logup_test logup_test.cpp)
target_compile_options(logup_test PRIVATE /W4 /EHsc /utf-8)

# identity_test: the player's key and its signature (identity.h, third_party/ed25519) against the server's, no game.
add_executable(identity_test identity_test.cpp)
target_link_libraries(identity_test PRIVATE ed25519)
target_compile_options(identity_test PRIVATE /W4 /EHsc /utf-8)

# popshare_test: what a population host shares (popshare.h), no game.
add_executable(popshare_test popshare_test.cpp)
target_compile_options(popshare_test PRIVATE /W4 /EHsc /utf-8)

# rendezvous_test: joining through an introducer (rendezvous.h), no game.
add_executable(rendezvous_test rendezvous_test.cpp)
target_compile_options(rendezvous_test PRIVATE /W4 /EHsc /utf-8)

# status_test: the game's state for the launcher (status.h), no game.
add_executable(status_test status_test.cpp)
target_compile_options(status_test PRIVATE /W4 /EHsc /utf-8)

# filecache_test: resource files kept between visits (filecache.h), in a folder of its own, no game.
add_executable(filecache_test filecache_test.cpp)
target_compile_options(filecache_test PRIVATE /W4 /EHsc /utf-8)

# sha256_test: SHA-256 and the password proof (sha256.h) against the server's vector, no game.
add_executable(sha256_test sha256_test.cpp)
target_compile_options(sha256_test PRIVATE /W4 /EHsc /utf-8)

# pads_test: the one-controller-per-game filter (pads.h) on this program's own XInput imports, no game.
add_executable(pads_test pads_test.cpp)
target_compile_options(pads_test PRIVATE /W4 /EHsc /utf-8)
target_link_libraries(pads_test PRIVATE xinput)

# arm_test: arming a copy of another player (arm.h: give, wait, draw, put away), no game.
add_executable(arm_test arm_test.cpp)
target_compile_options(arm_test PRIVATE /W4 /EHsc /utf-8)

# outfit_test: what a player wears between games and the steps of dressing a copy (outfit.h), no game.
add_executable(outfit_test outfit_test.cpp)
target_compile_options(outfit_test PRIVATE /W4 /EHsc /utf-8)

# aim_test: a copy that aims and fires like its player (aim.h: the weapon task's block, when it is given), no game.
add_executable(aim_test aim_test.cpp)
target_compile_options(aim_test PRIVATE /W4 /EHsc /utf-8)

# combat_test: PvP decisions with no game (combat.h: whose damage a copy's drop is, health that follows, HURTs).
add_executable(combat_test combat_test.cpp)
target_compile_options(combat_test PRIVATE /W4 /EHsc /utf-8)

# ui_preview: the in-game interface (ui_kit.h) drawn on a picture, no game (see ui_preview.cpp).
add_executable(ui_preview ui_preview.cpp ui_fonts.rc)
target_compile_options(ui_preview PRIVATE /W4 /EHsc /utf-8)
# scripts_test: the client scripts (scripts.cpp) against a real vimp-server, natives stubbed, no game.
add_executable(scripts_test scripts_test.cpp scripts.cpp script_sandbox.cpp nui.cpp native_prompts.cpp voice.cpp)
target_compile_definitions(scripts_test PRIVATE VICEHOOK_BUILDING)
target_include_directories(scripts_test PRIVATE "${VICEHOOK_DIR}/sdk/inc" "${CMAKE_CURRENT_BINARY_DIR}/gen")
target_link_libraries(scripts_test PRIVATE ws2_32 lua54 opus winmm)
target_compile_options(scripts_test PRIVATE /W4 /EHsc /utf-8)

# voice_test: the voice chat (voice.cpp) through a real vimp-server, no game, no devices (see voice_test.cpp).
add_executable(voice_test voice_test.cpp voice.cpp)
target_link_libraries(voice_test PRIVATE ws2_32 opus winmm)
target_compile_options(voice_test PRIVATE /W4 /EHsc /utf-8)

# script_guard_test: the checks on resource names, file paths and script blobs (script_guard.h) and
# the client scripts' Lua libraries (script_sandbox.cpp), no game, no server.
add_executable(script_guard_test script_guard_test.cpp script_sandbox.cpp)
target_link_libraries(script_guard_test PRIVATE lua54)
target_compile_options(script_guard_test PRIVATE /W4 /EHsc /utf-8)
