/*
 * What FFmpeg's OpenH264 encoder calls, without OpenH264: no package holds the
 * library. The app fetches Cisco's own file and opens it, and these functions
 * hand the calls on to it. Nothing looks for a copy on the computer: without
 * the file the encoder doesn't open.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <stddef.h>
#include <wels/codec_api.h>
#include <wels/codec_ver.h>

/* A function of the library if this process has opened it, by the library's own name. */
static void *function(const char *name) {
    void *library = dlopen("libopenh264.so.8", RTLD_NOW | RTLD_NOLOAD);
    return library ? dlsym(library, name) : NULL;
}

int WelsCreateSVCEncoder(ISVCEncoder **encoder) {
    int (*create)(ISVCEncoder **) = function("WelsCreateSVCEncoder");
    return create ? create(encoder) : cmInitParaError;
}

void WelsDestroySVCEncoder(ISVCEncoder *encoder) {
    void (*destroy)(ISVCEncoder *) = function("WelsDestroySVCEncoder");
    if (destroy)
        destroy(encoder);
}

/* FFmpeg's configure looks for this one: the version of the headers. */
OpenH264Version WelsGetCodecVersion(void) {
    return (OpenH264Version){OPENH264_MAJOR, OPENH264_MINOR, OPENH264_REVISION, OPENH264_RESERVED};
}
