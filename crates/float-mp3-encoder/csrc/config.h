/* LAME 3.100 build configuration for Float DAW.
 *
 * Replaces the configure-generated config.h. Every supported compiler (MSVC 2015+,
 * clang, gcc) provides the C99 headers below, so the same settings serve macOS,
 * Windows, and Linux. The MP3 decoder (mpglib) and the frontend are not built.
 */
#ifndef FLOAT_LAME_CONFIG_H
#define FLOAT_LAME_CONFIG_H

#define STDC_HEADERS 1
#define HAVE_ERRNO_H 1
#define HAVE_FCNTL_H 1
#define HAVE_LIMITS_H 1
#define HAVE_STDINT_H 1
#define HAVE_STRCHR 1
#define HAVE_MEMCPY 1
#define PACKAGE "lame"
#define PROTOTYPES 1
#define USE_FAST_LOG 1
#define LAME_LIBRARY_BUILD 1

#include <stdint.h>

typedef float ieee754_float32_t;
typedef double ieee754_float64_t;
typedef long double ieee854_float80_t;

#if defined(_MSC_VER)
#pragma warning(disable : 4244 4305)
#endif

#endif
