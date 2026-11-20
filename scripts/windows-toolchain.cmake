# cargo-xwin supplies the SDK paths; keep them in its managed cache.
include("$ENV{POIBOX_XWIN_TOOLCHAIN}")

# OpenVR uses CMake's old runtime policy, which otherwise adds /MD after /MT.
# These helpers build Release only, matching sherpa's static-CRT libraries.
foreach(language C CXX)
  set(CMAKE_${language}_FLAGS_RELEASE "/O2 /Ob2 /DNDEBUG /MT" CACHE STRING "" FORCE)
endforeach()
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded" CACHE STRING "" FORCE)
