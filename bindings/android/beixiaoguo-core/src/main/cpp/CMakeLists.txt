cmake_minimum_required(VERSION 3.22.1)
project(beixiaoguo_core_jni C)

set(CORE_REPOSITORY_ROOT "${CMAKE_CURRENT_LIST_DIR}/../../../../../..")
set(CORE_LIBRARY "${CORE_REPOSITORY_ROOT}/build/native/android/${ANDROID_ABI}/libcore_ffi.so")
if(NOT EXISTS "${CORE_LIBRARY}")
    message(FATAL_ERROR "Missing Rust core library: ${CORE_LIBRARY}")
endif()

add_library(core_ffi SHARED IMPORTED)
# Rust's cdylib does not currently carry an Android SONAME. Without this property,
# CMake links the absolute build-tree path into libbxg_jni.so's DT_NEEDED entry,
# which cannot resolve after the AAR is installed. Link by the packaged library name.
set_target_properties(core_ffi PROPERTIES
    IMPORTED_LOCATION "${CORE_LIBRARY}"
    IMPORTED_NO_SONAME TRUE
)

add_library(bxg_jni SHARED jni_bridge.c)
target_include_directories(bxg_jni PRIVATE "${CORE_REPOSITORY_ROOT}/bindings/include")
target_link_libraries(bxg_jni core_ffi log)
