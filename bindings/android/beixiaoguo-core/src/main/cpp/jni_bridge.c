#include <jni.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "beixiaoguo_core.h"

#define MAX_JNI_UTF16_UNITS 65536u
#define MAX_JNI_UTF8_BYTES 65536u
#define MAX_JNI_OPERATION_UTF16_UNITS (2u * 1024u * 1024u)
#define MAX_JNI_OPERATION_UTF8_BYTES (2u * 1024u * 1024u)

static const char *INPUT_ERROR =
    "{\"ok\":false,\"error\":{\"code\":\"invalid_argument\",\"message\":\"JNI input is null, too large, or cannot be encoded as UTF-8.\"}}";

/* Advance one UTF-16 code unit (or surrogate pair), rejecting invalid UTF-16
 * and embedded NUL because the C ABI accepts explicit lengths but this JNI
 * bridge deliberately passes NUL-terminated buffers to it. */
static int next_codepoint(const jchar *chars, jsize length, jsize *index,
                          uint32_t *codepoint) {
    uint32_t code = chars[*index];
    if (code == 0u) {
        return 0;
    }
    if (code >= 0xD800u && code <= 0xDBFFu) {
        if (*index + 1 >= length) {
            return 0;
        }
        uint32_t low = chars[*index + 1];
        if (low < 0xDC00u || low > 0xDFFFu) {
            return 0;
        }
        code = 0x10000u + ((code - 0xD800u) << 10) + (low - 0xDC00u);
        ++(*index);
    } else if (code >= 0xDC00u && code <= 0xDFFFu) {
        return 0;
    }
    *codepoint = code;
    return 1;
}

static size_t utf8_width(uint32_t code) {
    if (code <= 0x7Fu) {
        return 1u;
    }
    if (code <= 0x7FFu) {
        return 2u;
    }
    if (code <= 0xFFFFu) {
        return 3u;
    }
    return 4u;
}

static char *copy_utf8_with_limit(JNIEnv *env, jstring value,
                                  size_t max_utf16_units, size_t max_utf8_bytes) {
    if (value == NULL || (*env)->ExceptionCheck(env)) {
        return NULL;
    }
    jsize length = (*env)->GetStringLength(env, value);
    if ((*env)->ExceptionCheck(env) || length < 0 || (size_t)length > max_utf16_units) {
        return NULL;
    }
    const jchar *chars = (*env)->GetStringChars(env, value, NULL);
    if (chars == NULL) {
        return NULL;
    }
    if ((*env)->ExceptionCheck(env)) {
        (*env)->ReleaseStringChars(env, value, chars);
        return NULL;
    }

    /* Validate the entire UTF-16 input and compute its UTF-8 byte length
     * before allocating, using the caller-specific hard bound. */
    size_t utf8_bytes = 0u;
    for (jsize index = 0; index < length; ++index) {
        uint32_t code = 0u;
        if (!next_codepoint(chars, length, &index, &code)) {
            (*env)->ReleaseStringChars(env, value, chars);
            return NULL;
        }
        size_t width = utf8_width(code);
        if (width > max_utf8_bytes - utf8_bytes) {
            (*env)->ReleaseStringChars(env, value, chars);
            return NULL;
        }
        utf8_bytes += width;
    }

    char *output = (char *)malloc(utf8_bytes + 1u);
    if (output == NULL) {
        (*env)->ReleaseStringChars(env, value, chars);
        return NULL;
    }

    size_t out = 0u;
    for (jsize index = 0; index < length; ++index) {
        uint32_t code = 0u;
        /* The first pass validated every code unit. Retain a defensive check
         * so any unexpected failure still frees and releases all resources. */
        if (!next_codepoint(chars, length, &index, &code)) {
            free(output);
            (*env)->ReleaseStringChars(env, value, chars);
            return NULL;
        }
        if (code <= 0x7Fu) {
            output[out++] = (char)code;
        } else if (code <= 0x7FFu) {
            output[out++] = (char)(0xC0u | (code >> 6));
            output[out++] = (char)(0x80u | (code & 0x3Fu));
        } else if (code <= 0xFFFFu) {
            output[out++] = (char)(0xE0u | (code >> 12));
            output[out++] = (char)(0x80u | ((code >> 6) & 0x3Fu));
            output[out++] = (char)(0x80u | (code & 0x3Fu));
        } else {
            output[out++] = (char)(0xF0u | (code >> 18));
            output[out++] = (char)(0x80u | ((code >> 12) & 0x3Fu));
            output[out++] = (char)(0x80u | ((code >> 6) & 0x3Fu));
            output[out++] = (char)(0x80u | (code & 0x3Fu));
        }
    }
    output[out] = '\0';
    (*env)->ReleaseStringChars(env, value, chars);
    return output;
}

static char *copy_utf8(JNIEnv *env, jstring value) {
    return copy_utf8_with_limit(env, value, MAX_JNI_UTF16_UNITS, MAX_JNI_UTF8_BYTES);
}

static jstring response_string(JNIEnv *env, char *response) {
    if (response == NULL) {
        return (*env)->NewStringUTF(env, INPUT_ERROR);
    }
    jstring result = (*env)->NewStringUTF(env, response);
    bxg_free_string(response);
    return result;
}


JNIEXPORT jstring JNICALL
Java_com_beixiaoguo_core_NativeBridge_nativeCreate(JNIEnv *env, jobject self,
                                                   jstring device_json,
                                                   jstring profile_json,
                                                   jstring config_json) {
    (void)self;
    char *device = copy_utf8(env, device_json);
    char *profile = copy_utf8(env, profile_json);
    char *config = copy_utf8(env, config_json);
    if (device == NULL || profile == NULL || config == NULL) {
        free(device);
        free(profile);
        free(config);
        if ((*env)->ExceptionCheck(env)) {
            return NULL;
        }
        return (*env)->NewStringUTF(env, INPUT_ERROR);
    }

    char *response = bxg_client_create_json(
        (const uint8_t *)device, strlen(device),
        (const uint8_t *)profile, strlen(profile),
        (const uint8_t *)config, strlen(config));
    free(device);
    free(profile);
    free(config);
    return response_string(env, response);
}

JNIEXPORT jstring JNICALL
Java_com_beixiaoguo_core_NativeBridge_nativeCall(JNIEnv *env, jobject self,
                                                 jlong handle, jstring operation,
                                                 jstring arguments_json) {
    (void)self;
    char *operation_utf8 = copy_utf8(env, operation);
    char *arguments_utf8 = copy_utf8_with_limit(
        env, arguments_json, MAX_JNI_OPERATION_UTF16_UNITS, MAX_JNI_OPERATION_UTF8_BYTES);
    if (operation_utf8 == NULL || arguments_utf8 == NULL || handle <= 0) {
        free(operation_utf8);
        free(arguments_utf8);
        if ((*env)->ExceptionCheck(env)) {
            return NULL;
        }
        return (*env)->NewStringUTF(env, INPUT_ERROR);
    }
    char *response = bxg_client_call_json((uint64_t)handle,
                                         (const uint8_t *)operation_utf8,
                                         strlen(operation_utf8),
                                         (const uint8_t *)arguments_utf8,
                                         strlen(arguments_utf8));
    free(operation_utf8);
    free(arguments_utf8);
    return response_string(env, response);
}

JNIEXPORT jstring JNICALL
Java_com_beixiaoguo_core_NativeBridge_nativeClose(JNIEnv *env, jobject self,
                                                  jlong handle, jint grace_ms) {
    (void)self;
    if (handle <= 0 || grace_ms < 0) {
        return (*env)->NewStringUTF(env, INPUT_ERROR);
    }
    return response_string(env, bxg_client_close((uint64_t)handle, (uint32_t)grace_ms));
}

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    (void)vm;
    (void)reserved;
    return JNI_VERSION_1_6;
}
