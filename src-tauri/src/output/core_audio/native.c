#include <AudioToolbox/AudioToolbox.h>
#include <CoreAudio/CoreAudio.h>
#include <CoreFoundation/CoreFoundation.h>
#include <errno.h>

#include <math.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#define GLOBAL(selector) ((AudioObjectPropertyAddress){selector, kAudioObjectPropertyScopeGlobal, 0})
#define OUTPUT(selector) ((AudioObjectPropertyAddress){selector, kAudioDevicePropertyScopeOutput, 0})
#define INPUT(selector) ((AudioObjectPropertyAddress){selector, kAudioDevicePropertyScopeInput, 0})

static OSStatus get(AudioObjectID object, AudioObjectPropertyAddress property, void *value,
                    UInt32 size) {
    UInt32 actual = size;
    OSStatus status = AudioObjectGetPropertyData(object, &property, 0, NULL, &actual, value);
    return !status && actual != size ? kAudioHardwareBadPropertySizeError : status;
}

static OSStatus set(AudioObjectID object, AudioObjectPropertyAddress property, const void *value,
                    UInt32 size) {
    return AudioObjectSetPropertyData(object, &property, 0, NULL, size, value);
}

static OSStatus list(AudioObjectID object, AudioObjectPropertyAddress property, size_t item_size,
                     void **items, UInt32 *count) {
    UInt32 size = 0;
    OSStatus status = AudioObjectGetPropertyDataSize(object, &property, 0, NULL, &size);
    *count = 0;
    *items = NULL;
    if (status || !size) return status;
    void *data = malloc(size);
    if (!data) return ENOMEM;
    status = AudioObjectGetPropertyData(object, &property, 0, NULL, &size, data);
    if (status || size % item_size) {
        free(data);
        return status ? status : kAudioHardwareBadPropertySizeError;
    }
    *items = data;
    *count = (UInt32)(size / item_size);
    return noErr;
}

static char *utf8(CFStringRef string) {
    CFIndex size = CFStringGetMaximumSizeForEncoding(CFStringGetLength(string), kCFStringEncodingUTF8) + 1;
    if (size <= 0) return NULL;
    char *result = malloc((size_t)size);
    if (result && !CFStringGetCString(string, result, size, kCFStringEncodingUTF8)) {
        free(result);
        return NULL;
    }
    return result;
}

OSStatus bitstream_audio_devices(void (*append)(void *, AudioObjectID, const char *, const char *),
                                 void *context) {
    void *items;
    UInt32 count;
    OSStatus status = list(kAudioObjectSystemObject, GLOBAL(kAudioHardwarePropertyDevices),
                           sizeof(AudioObjectID), &items, &count);
    if (status) return status;
    const AudioObjectID *devices = items;
    for (UInt32 index = 0; index < count; ++index) {
        AudioObjectID device = devices[index];
        UInt32 stream_bytes = 0;
        AudioObjectPropertyAddress streams = OUTPUT(kAudioDevicePropertyStreams);
        if (AudioObjectGetPropertyDataSize(device, &streams, 0, NULL, &stream_bytes) || !stream_bytes)
            continue;
        UInt32 alive = 0;
        if (get(device, GLOBAL(kAudioDevicePropertyDeviceIsAlive), &alive, sizeof(alive)) || !alive)
            continue;
        CFStringRef uid = NULL, name = NULL;
        if (!get(device, GLOBAL(kAudioDevicePropertyDeviceUID), &uid, sizeof(uid)) && uid &&
            !get(device, GLOBAL(kAudioObjectPropertyName), &name, sizeof(name)) && name) {
            char *uid_string = utf8(uid);
            char *name_string = utf8(name);
            if (uid_string && name_string) append(context, device, uid_string, name_string);
            free(uid_string);
            free(name_string);
        }
        if (uid) CFRelease(uid);
        if (name) CFRelease(name);
    }
    free(items);
    return noErr;
}

OSStatus bitstream_audio_default(AudioObjectID *device) {
    return get(kAudioObjectSystemObject, GLOBAL(kAudioHardwarePropertyDefaultOutputDevice),
               device, sizeof(*device));
}

OSStatus bitstream_audio_direct_transport(AudioObjectID device, UInt32 *supported) {
    UInt32 transport = 0;
    OSStatus status = get(device, GLOBAL(kAudioDevicePropertyTransportType), &transport, sizeof(transport));
    if (status) return status;
    *supported = transport == kAudioDeviceTransportTypeUSB ||
        transport == kAudioDeviceTransportTypeHDMI || transport == kAudioDeviceTransportTypeDisplayPort ||
        transport == kAudioDeviceTransportTypeThunderbolt || transport == kAudioDeviceTransportTypeFireWire ||
        transport == kAudioDeviceTransportTypePCI;
    return noErr;
}

enum { QUEUE_BUFFERS = 6, QUEUE_PREFILL = 3 };

typedef struct {
    AudioStreamID stream;
    AudioStreamBasicDescription saved_physical, saved_virtual, negotiated;
    Float64 saved_rate;
    AudioDeviceIOProcID proc;
    bool owns_hog, restore_format, started;
    bool dop, dop_phase;
    unsigned char dop_silence[2][3];
    size_t capacity;
    unsigned char *ring;
    _Atomic uint64_t read, written, discard_through, audio_deadline, last_render;
    _Atomic bool bad_layout;
    uint64_t next_check;
    UInt32 latency;
    double ticks_per_frame;
} DirectOutput;

typedef struct {
    AudioQueueRef queue;
    AudioQueueBufferRef buffers[QUEUE_BUFFERS];
    _Atomic UInt32 available;
    _Atomic uint64_t pending;
    UInt32 slot, offset, buffer_frames, enqueued;
    uint64_t submitted;
    uint64_t played_at_check, last_progress;
    bool started, draining;
} SharedOutput;

typedef struct {
    AudioObjectID device;
    UInt32 channels, frame_bytes, rate;
    bool exclusive;
    union {
        DirectOutput direct;
        SharedOutput shared;
    };
} AudioOutput;

// The physical and virtual streams may differ in the mixability flag. Their
// sample layouts must agree. Reserved bytes do not describe the sample layout.
static bool same_pcm(AudioStreamBasicDescription a, AudioStreamBasicDescription b) {
    UInt32 ignored_flags = kAudioFormatFlagIsNonMixable;
    if (a.mFormatFlags & b.mFormatFlags & kAudioFormatFlagIsPacked)
        ignored_flags |= kAudioFormatFlagIsAlignedHigh;
    return a.mSampleRate == b.mSampleRate && a.mFormatID == b.mFormatID &&
        !((a.mFormatFlags ^ b.mFormatFlags) & ~ignored_flags) &&
        a.mBytesPerPacket == b.mBytesPerPacket && a.mFramesPerPacket == b.mFramesPerPacket &&
        a.mBytesPerFrame == b.mBytesPerFrame && a.mChannelsPerFrame == b.mChannelsPerFrame &&
        a.mBitsPerChannel == b.mBitsPerChannel;
}

static bool matches_source_format(AudioStreamBasicDescription pcm, UInt32 depth, UInt32 channels) {
    const UInt32 required = kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked;
    const UInt32 allowed = required | kAudioFormatFlagIsAlignedHigh | kAudioFormatFlagIsNonMixable;
    return pcm.mFormatID == kAudioFormatLinearPCM && (pcm.mFormatFlags & required) == required &&
        !(pcm.mFormatFlags & ~allowed) && pcm.mFramesPerPacket == 1 &&
        pcm.mBytesPerPacket == pcm.mBytesPerFrame && pcm.mChannelsPerFrame == channels &&
        pcm.mBitsPerChannel == depth && pcm.mBytesPerFrame == channels * (depth / 8);
}

static OSStatus apply_rate(AudioObjectID device, Float64 rate) {
    AudioObjectPropertyAddress property = GLOBAL(kAudioDevicePropertyNominalSampleRate);
    Float64 actual = 0;
    OSStatus status = get(device, property, &actual, sizeof(actual));
    if (status || actual == rate) return status;
    status = set(device, property, &rate, sizeof(rate));
    if (status) return status;
    for (unsigned attempt = 0; attempt < 30; ++attempt) {
        status = get(device, property, &actual, sizeof(actual));
        if (status || actual == rate) return status;
        nanosleep(&(struct timespec){.tv_nsec = 10000000}, NULL);
    }
    return kAudioHardwareUnsupportedOperationError;
}

static OSStatus apply_format(AudioStreamID stream, AudioObjectPropertySelector selector,
                             AudioStreamBasicDescription wanted, bool match_mixability) {
    AudioObjectPropertyAddress property = GLOBAL(selector);
    UInt32 match = match_mixability ? kAudioFormatFlagIsNonMixable : 0;
    AudioStreamBasicDescription applied = {0};
    OSStatus status = get(stream, property, &applied, sizeof(applied));
    if (status) return status;
    if (same_pcm(applied, wanted) && !((applied.mFormatFlags ^ wanted.mFormatFlags) & match))
        return noErr;
    status = set(stream, property, &wanted, sizeof(wanted));
    if (status) return status;
    for (unsigned attempt = 0; attempt < 30; ++attempt) {
        status = get(stream, property, &applied, sizeof(applied));
        if (status) return status;
        if (same_pcm(applied, wanted) && !((applied.mFormatFlags ^ wanted.mFormatFlags) & match))
            return noErr;
        nanosleep(&(struct timespec){.tv_nsec = 10000000}, NULL);
    }
    return kAudioDeviceUnsupportedFormatError;
}

static OSStatus apply_physical(AudioObjectID device, AudioStreamID stream,
                               AudioStreamBasicDescription format, bool match_mixability) {
    // A physical format change can set the depth and rate in a single device transaction.
    OSStatus status = apply_format(stream, kAudioStreamPropertyPhysicalFormat, format, match_mixability);
    Float64 rate = 0;
    OSStatus rate_status = get(device, GLOBAL(kAudioDevicePropertyNominalSampleRate), &rate, sizeof(rate));
    if (rate_status || rate == format.mSampleRate) return status ? status : rate_status;

    // Some devices require the nominal rate to be set independently first.
    rate_status = apply_rate(device, format.mSampleRate);
    if (rate_status) return rate_status;
    return apply_format(stream, kAudioStreamPropertyPhysicalFormat, format, match_mixability);
}

static OSStatus verify_direct(const AudioOutput *output) {
    const DirectOutput *direct = &output->direct;
    pid_t owner = -1;
    Float64 rate = 0;
    AudioStreamBasicDescription physical = {0}, virtual = {0};
    if (get(output->device, GLOBAL(kAudioDevicePropertyHogMode), &owner, sizeof(owner)) ||
        owner != getpid() ||
        get(output->device, GLOBAL(kAudioDevicePropertyNominalSampleRate), &rate, sizeof(rate)) ||
        rate != output->rate ||
        get(direct->stream, GLOBAL(kAudioStreamPropertyPhysicalFormat), &physical, sizeof(physical)) ||
        get(direct->stream, GLOBAL(kAudioStreamPropertyVirtualFormat), &virtual, sizeof(virtual)) ||
        !same_pcm(physical, direct->negotiated) || !same_pcm(virtual, direct->negotiated) ||
        !(virtual.mFormatFlags & kAudioFormatFlagIsNonMixable))
        return kAudioDeviceUnsupportedFormatError;
    return noErr;
}

static void render_dop(AudioOutput *output, unsigned char *dest, size_t frames, size_t limit) {
    DirectOutput *direct = &output->direct;
    size_t audio_bytes = frames * output->frame_bytes;
    // Silence may shift the phase at the next ring read. Change marker bytes
    // only, so the DSD payload and the channel order remain intact.
    if (frames && dest[2] != direct->dop_silence[direct->dop_phase][2]) {
        unsigned char mask = direct->dop_silence[0][2] ^ direct->dop_silence[1][2];
        for (size_t byte = 2; byte < audio_bytes; byte += 3) dest[byte] ^= mask;
    }
    direct->dop_phase ^= (frames % 2) != 0;
    for (size_t frame = frames; frame < limit; ++frame) {
        for (UInt32 channel = 0; channel < output->channels; ++channel) {
            memcpy(dest + frame * output->frame_bytes + channel * 3,
                   direct->dop_silence[direct->dop_phase], 3);
        }
        direct->dop_phase = !direct->dop_phase;
    }
}

static OSStatus render_direct(AudioObjectID device, const AudioTimeStamp *now,
                              const AudioBufferList *input, const AudioTimeStamp *input_time,
                              AudioBufferList *buffers, const AudioTimeStamp *output_time, void *context) {
    (void)device;
    (void)input;
    (void)input_time;
    AudioOutput *output = context;
    DirectOutput *direct = &output->direct;
    // HAL can call the IOProc before it enables the output buffer. Leave queued
    // audio untouched until it provides a buffer or the playback watchdog trips.
    if (!buffers || !buffers->mNumberBuffers) return noErr;
    AudioBuffer *buffer = &buffers->mBuffers[0];
    if (buffers->mNumberBuffers != 1 ||
        (buffer->mData && (buffer->mNumberChannels != output->channels ||
                           buffer->mDataByteSize % output->frame_bytes))) {
        atomic_store_explicit(&direct->bad_layout, true, memory_order_relaxed);
        return noErr;
    }
    if (!buffer->mData || !buffer->mDataByteSize) return noErr;
    uint64_t callback_time = now->mFlags & kAudioTimeStampHostTimeValid ? now->mHostTime : AudioGetCurrentHostTime();
    atomic_store_explicit(&direct->last_render, callback_time, memory_order_relaxed);
    // HAL pre-clears PCM buffers. DoP needs valid carrier silence instead.
    UInt32 limit = buffer->mDataByteSize / output->frame_bytes;
    unsigned char *dest = buffer->mData;
    uint64_t read = atomic_load_explicit(&direct->read, memory_order_relaxed);
    uint64_t discard_through = atomic_load_explicit(&direct->discard_through, memory_order_acquire);
    if (read < discard_through) {
        read = discard_through;
        atomic_store_explicit(&direct->read, read, memory_order_release);
    }
    uint64_t available = atomic_load_explicit(&direct->written, memory_order_acquire) - read;
    size_t frames = available < limit ? (size_t)available : limit;
    if (frames) {
        size_t start = (size_t)(read % direct->capacity);
        size_t first = direct->capacity - start;
        if (first > frames) first = frames;
        memcpy(dest, direct->ring + start * output->frame_bytes, first * output->frame_bytes);
        memcpy(dest + first * output->frame_bytes, direct->ring, (frames - first) * output->frame_bytes);
        bool timestamped = output_time->mFlags & kAudioTimeStampHostTimeValid;
        uint64_t timestamp = timestamped ? output_time->mHostTime : callback_time;
        double delay = ((double)frames + direct->latency + (timestamped ? 0 : limit)) * direct->ticks_per_frame;
        atomic_store_explicit(&direct->audio_deadline, timestamp + (uint64_t)ceil(delay), memory_order_relaxed);
        atomic_store_explicit(&direct->read, read + frames, memory_order_release);
    }
    if (direct->dop) render_dop(output, dest, frames, limit);
    return noErr;
}

static OSStatus disable_input(AudioOutput *output) {
    AudioObjectPropertyAddress streams = INPUT(kAudioDevicePropertyStreams);
    UInt32 size = 0;
    OSStatus status = AudioObjectGetPropertyDataSize(output->device, &streams, 0, NULL, &size);
    if (status == kAudioHardwareUnknownPropertyError) return noErr;
    if (status || !size) return status;
    UInt32 bytes = (UInt32)offsetof(AudioHardwareIOProcStreamUsage, mStreamIsOn) + size;
    AudioHardwareIOProcStreamUsage *usage = calloc(1, bytes);
    if (!usage) return ENOMEM;
    usage->mIOProc = (void *)output->direct.proc;
    usage->mNumberStreams = size / sizeof(AudioStreamID);
    status = set(output->device, INPUT(kAudioDevicePropertyIOProcStreamUsage), usage, bytes);
    free(usage);
    return status;
}

static OSStatus open_direct(AudioOutput *output, UInt32 depth, const char **error) {
    DirectOutput *direct = &output->direct;
    AudioObjectID device = output->device;
    *error = "Direct Core Audio requires one interleaved output stream";
    void *items;
    UInt32 count;
    OSStatus status = list(device, OUTPUT(kAudioDevicePropertyStreams), sizeof(AudioStreamID), &items, &count);
    if (status) return status;
    if (count == 1) direct->stream = *(const AudioStreamID *)items;
    free(items);
    if (count != 1) return kAudioDeviceUnsupportedFormatError;

    *error = "The device does not advertise an exact match for the source sample rate and bit depth";
    status = list(direct->stream, GLOBAL(kAudioStreamPropertyAvailablePhysicalFormats),
                  sizeof(AudioStreamRangedDescription), &items, &count);
    if (status) return status;
    const AudioStreamRangedDescription *formats = items;
    // Prefer a physical format that can put the stream into non-mixing mode directly.
    AudioStreamBasicDescription nonmixable = {0}, mixable = {0};
    for (UInt32 index = 0; index < count; ++index) {
        AudioStreamBasicDescription physical = formats[index].mFormat;
        AudioValueRange rates = formats[index].mSampleRateRange;
        if (output->rate < rates.mMinimum || output->rate > rates.mMaximum ||
            (physical.mSampleRate && physical.mSampleRate != output->rate) ||
            !matches_source_format(physical, depth, output->channels)) continue;
        physical.mSampleRate = output->rate;
        if (physical.mFormatFlags & kAudioFormatFlagIsNonMixable) nonmixable = physical;
        else mixable = physical;
    }
    free(items);
    if (!nonmixable.mFormatID && !mixable.mFormatID) return kAudioDeviceUnsupportedFormatError;

    *error = "Core Audio could not take exclusive access to the device";
    AudioObjectPropertyAddress hog = GLOBAL(kAudioDevicePropertyHogMode);
    pid_t owner = -1;
    status = get(device, hog, &owner, sizeof(owner));
    if (status) return status;
    // Setting this property toggles ownership. Never toggle a device we already own.
    if (owner != -1) return kAudioHardwareIllegalOperationError;
    owner = getpid();
    status = set(device, hog, &owner, sizeof(owner));
    if (status) return status;
    direct->owns_hog = true;
    status = get(device, hog, &owner, sizeof(owner));
    if (status || owner != getpid()) return status ? status : kAudioHardwareIllegalOperationError;

    *error = "Core Audio could not read the device's current format";
    status = get(device, GLOBAL(kAudioDevicePropertyNominalSampleRate), &direct->saved_rate,
                 sizeof(direct->saved_rate));
    if (status) return status;
    status = get(direct->stream, GLOBAL(kAudioStreamPropertyPhysicalFormat), &direct->saved_physical,
                 sizeof(direct->saved_physical));
    if (status) return status;
    status = get(direct->stream, GLOBAL(kAudioStreamPropertyVirtualFormat), &direct->saved_virtual,
                 sizeof(direct->saved_virtual));
    if (status) return status;
    direct->restore_format = true;

    *error = "Core Audio could not apply the exact source format in non-mixing mode";
    const AudioStreamBasicDescription candidates[] = {nonmixable, mixable};
    for (size_t index = 0; index < sizeof(candidates) / sizeof(*candidates); ++index) {
        AudioStreamBasicDescription physical = candidates[index];
        if (!physical.mFormatID) continue;
        bool match_mixability = physical.mFormatFlags & kAudioFormatFlagIsNonMixable;
        status = apply_physical(device, direct->stream, physical, match_mixability);
        if (status) continue;
        AudioStreamBasicDescription virtual = physical;
        virtual.mFormatFlags |= kAudioFormatFlagIsNonMixable;
        status = apply_format(direct->stream, kAudioStreamPropertyVirtualFormat, virtual, true);
        if (status) continue;
        direct->negotiated = physical;
        if (verify_direct(output)) continue;
        output->frame_bytes = physical.mBytesPerFrame;
        break;
    }
    if (!output->frame_bytes) return kAudioDeviceUnsupportedFormatError;

    *error = "Core Audio could not allocate the direct playback buffer";
    UInt32 period = 0, device_latency = 0, stream_latency = 0;
    get(device, GLOBAL(kAudioDevicePropertyBufferFrameSize), &period, sizeof(period));
    get(device, OUTPUT(kAudioDevicePropertyLatency), &device_latency, sizeof(device_latency));
    get(direct->stream, GLOBAL(kAudioStreamPropertyLatency), &stream_latency, sizeof(stream_latency));
    direct->latency = device_latency + stream_latency;
    direct->ticks_per_frame = AudioGetHostClockFrequency() / output->rate;
    direct->capacity = output->rate / 20 + 2 * (size_t)period;
    direct->ring = calloc(direct->capacity, output->frame_bytes);
    if (!direct->ring) return ENOMEM;
    atomic_init(&direct->read, 0);
    atomic_init(&direct->written, 0);
    atomic_init(&direct->discard_through, 0);
    atomic_init(&direct->audio_deadline, 0);
    atomic_init(&direct->bad_layout, false);
    atomic_init(&direct->last_render, AudioGetCurrentHostTime());

    *error = "Core Audio could not start the exclusive output stream";
    status = AudioDeviceCreateIOProcID(device, render_direct, output, &direct->proc);
    if (status) return status;
    status = disable_input(output);
    if (status) return status;
    status = AudioDeviceStart(device, direct->proc);
    if (status) return status;
    direct->started = true;
    direct->next_check = AudioGetCurrentHostTime() + (uint64_t)(AudioGetHostClockFrequency() / 4);
    return verify_direct(output);
}

static void return_shared_buffer(void *context, AudioQueueRef queue, AudioQueueBufferRef buffer) {
    (void)queue;
    AudioOutput *output = context;
    SharedOutput *shared = &output->shared;
    for (UInt32 slot = 0; slot < QUEUE_BUFFERS; ++slot) {
        if (shared->buffers[slot] == buffer) {
            atomic_fetch_sub_explicit(&shared->pending, buffer->mAudioDataByteSize / output->frame_bytes,
                                      memory_order_relaxed);
            atomic_fetch_or_explicit(&shared->available, 1u << slot, memory_order_release);
            return;
        }
    }
}

static OSStatus open_shared(AudioOutput *output, bool floating, const char **error) {
    SharedOutput *shared = &output->shared;
    output->frame_bytes = 4 * output->channels;
    const AudioStreamBasicDescription pcm = {
        .mSampleRate = output->rate,
        .mFormatID = kAudioFormatLinearPCM,
        .mFormatFlags = kAudioFormatFlagIsPacked |
            (floating ? kAudioFormatFlagIsFloat : kAudioFormatFlagIsSignedInteger),
        .mBytesPerPacket = output->frame_bytes,
        .mFramesPerPacket = 1,
        .mBytesPerFrame = output->frame_bytes,
        .mChannelsPerFrame = output->channels,
        .mBitsPerChannel = 32,
    };
    atomic_init(&shared->available, (1u << QUEUE_BUFFERS) - 1);
    atomic_init(&shared->pending, 0);
    shared->buffer_frames = output->rate / 100;
    shared->slot = QUEUE_BUFFERS;
    *error = "Core Audio could not create a shared playback queue";
    OSStatus status = AudioQueueNewOutput(&pcm, return_shared_buffer, output, NULL, NULL, 0, &shared->queue);
    if (status) return status;

    *error = "Core Audio could not select the shared output device";
    CFStringRef uid = NULL;
    status = get(output->device, GLOBAL(kAudioDevicePropertyDeviceUID), &uid, sizeof(uid));
    if (status || !uid) return status ? status : kAudioHardwareBadDeviceError;
    status = AudioQueueSetProperty(shared->queue, kAudioQueueProperty_CurrentDevice, &uid, sizeof(uid));
    if (!status) {
        CFStringRef selected = NULL;
        UInt32 size = sizeof(selected);
        status = AudioQueueGetProperty(shared->queue, kAudioQueueProperty_CurrentDevice, &selected, &size);
        if (!status && (!selected || !CFEqual(uid, selected))) status = kAudioHardwareBadDeviceError;
        if (selected) CFRelease(selected);
    }
    CFRelease(uid);
    if (status) return status;

    *error = "Core Audio could not allocate shared playback buffers";
    for (UInt32 slot = 0; slot < QUEUE_BUFFERS; ++slot) {
        status = AudioQueueAllocateBuffer(shared->queue, shared->buffer_frames * output->frame_bytes,
                                          &shared->buffers[slot]);
        if (status) return status;
    }
    return noErr;
}

void bitstream_audio_close(AudioOutput *output) {
    if (output->exclusive) {
        DirectOutput *direct = &output->direct;
        bool proc_still_registered = false;
        if (direct->proc) {
            OSStatus stop = direct->started ? AudioDeviceStop(output->device, direct->proc) : noErr;
            OSStatus status = AudioDeviceDestroyIOProcID(output->device, direct->proc);
            proc_still_registered = status && status != kAudioHardwareBadDeviceError &&
                status != kAudioHardwareBadObjectError;
            if (proc_still_registered && stop && stop != kAudioHardwareNotRunningError) return;
        }
        if (direct->owns_hog) {
            pid_t owner = -1;
            AudioObjectPropertyAddress hog = GLOBAL(kAudioDevicePropertyHogMode);
            if (!get(output->device, hog, &owner, sizeof(owner)) && owner == getpid()) {
                if (direct->restore_format) {
                    apply_physical(output->device, direct->stream, direct->saved_physical, true);
                    if (direct->saved_rate != direct->saved_physical.mSampleRate)
                        apply_rate(output->device, direct->saved_rate);
                    apply_format(direct->stream, kAudioStreamPropertyVirtualFormat, direct->saved_virtual, true);
                }
                set(output->device, hog, &owner, sizeof(owner));
            }
        }
        // A registered IOProc could still reference the buffer and its context.
        if (proc_still_registered) return;
        free(direct->ring);
    } else if (output->shared.queue && AudioQueueDispose(output->shared.queue, true)) {
        return;
    }
    free(output);
}

OSStatus bitstream_audio_open(AudioObjectID device, UInt32 rate, UInt32 channels, UInt32 depth,
                              UInt32 floating, UInt32 exclusive, const unsigned char *dop_silence,
                              AudioOutput **result, const char **error) {
    *result = NULL;
    *error = "Invalid Core Audio PCM format";
    if (rate < 100 || !channels || channels > 32 ||
        (exclusive && (floating || channels > 2 || (depth != 16 && depth != 24 && depth != 32))) ||
        (dop_silence && (!exclusive || depth != 24)))
        return kAudioDeviceUnsupportedFormatError;
    *error = "Could not allocate the Core Audio output state";
    AudioOutput *output = calloc(1, sizeof(*output));
    if (!output) return ENOMEM;
    output->device = device;
    output->channels = channels;
    output->rate = rate;
    output->exclusive = exclusive != 0;
    if (dop_silence) {
        output->direct.dop = true;
        memcpy(output->direct.dop_silence, dop_silence, sizeof(output->direct.dop_silence));
    }
    OSStatus status = output->exclusive ? open_direct(output, depth, error) :
        open_shared(output, floating != 0, error);
    if (status) bitstream_audio_close(output);
    else *result = output;
    return status;
}

static OSStatus start_shared(SharedOutput *shared) {
    OSStatus status = AudioQueueStart(shared->queue, NULL);
    if (!status) {
        shared->last_progress = AudioGetCurrentHostTime();
        shared->started = true;
    }
    return status;
}

static OSStatus enqueue_shared(AudioOutput *output) {
    SharedOutput *shared = &output->shared;
    AudioQueueBufferRef buffer = shared->buffers[shared->slot];
    buffer->mAudioDataByteSize = shared->offset * output->frame_bytes;
    atomic_fetch_add_explicit(&shared->pending, shared->offset, memory_order_relaxed);
    OSStatus status = AudioQueueEnqueueBuffer(shared->queue, buffer, 0, NULL);
    if (status) {
        atomic_fetch_sub_explicit(&shared->pending, shared->offset, memory_order_relaxed);
        return status;
    }
    shared->submitted += shared->offset;
    shared->slot = QUEUE_BUFFERS;
    shared->offset = 0;
    if (!shared->started && ++shared->enqueued >= QUEUE_PREFILL) return start_shared(shared);
    return noErr;
}

OSStatus bitstream_audio_write(AudioOutput *output, const void *data, size_t frames, size_t *written) {
    *written = 0;
    if (!frames) return noErr;
    if (output->exclusive) {
        DirectOutput *direct = &output->direct;
        uint64_t write = atomic_load_explicit(&direct->written, memory_order_relaxed);
        uint64_t used = write - atomic_load_explicit(&direct->read, memory_order_acquire);
        size_t free_frames = direct->capacity - (size_t)used;
        if (frames > free_frames) frames = free_frames;
        size_t start = (size_t)(write % direct->capacity);
        size_t first = direct->capacity - start;
        if (first > frames) first = frames;
        memcpy(direct->ring + start * output->frame_bytes, data, first * output->frame_bytes);
        memcpy(direct->ring, (const unsigned char *)data + first * output->frame_bytes,
               (frames - first) * output->frame_bytes);
        atomic_store_explicit(&direct->written, write + frames, memory_order_release);
        *written = frames;
        return noErr;
    }

    SharedOutput *shared = &output->shared;
    if (shared->slot == QUEUE_BUFFERS) {
        UInt32 available = atomic_load_explicit(&shared->available, memory_order_acquire);
        if (!available) return noErr;
        shared->slot = (UInt32)__builtin_ctz(available);
        atomic_fetch_and_explicit(&shared->available, ~(1u << shared->slot), memory_order_acquire);
    }
    if (frames > shared->buffer_frames - shared->offset) frames = shared->buffer_frames - shared->offset;
    AudioQueueBufferRef buffer = shared->buffers[shared->slot];
    memcpy((unsigned char *)buffer->mAudioData + shared->offset * output->frame_bytes,
           data, frames * output->frame_bytes);
    shared->offset += (UInt32)frames;
    *written = frames;
    return shared->offset == shared->buffer_frames ? enqueue_shared(output) : noErr;
}

OSStatus bitstream_audio_finish(AudioOutput *output) {
    if (output->exclusive) return noErr;
    SharedOutput *shared = &output->shared;
    if (shared->offset) {
        OSStatus status = enqueue_shared(output);
        if (status) return status;
    }
    if (!shared->started && shared->enqueued) {
        OSStatus status = start_shared(shared);
        if (status) return status;
    }
    if (!shared->started) return noErr;
    OSStatus status = AudioQueueStop(shared->queue, false);
    if (!status) shared->draining = true;
    return status;
}

OSStatus bitstream_audio_padding(AudioOutput *output, uint64_t *frames) {
    if (output->exclusive) {
        DirectOutput *direct = &output->direct;
        if (atomic_load_explicit(&direct->bad_layout, memory_order_relaxed))
            return kAudioDeviceUnsupportedFormatError;
        uint64_t now = AudioGetCurrentHostTime();
        if (now >= direct->next_check) {
            uint64_t rendered = atomic_load_explicit(&direct->last_render, memory_order_relaxed);
            double frequency = AudioGetHostClockFrequency();
            if (now > rendered && now - rendered > (uint64_t)(frequency * 2))
                return kAudioHardwareNotRunningError;
            UInt32 running = 0;
            OSStatus status = get(output->device, GLOBAL(kAudioDevicePropertyDeviceIsRunning), &running, sizeof(running));
            if (status || !running) return status ? status : kAudioHardwareNotRunningError;
            status = verify_direct(output);
            if (status) return status;
            direct->next_check = now + (uint64_t)(frequency / 4);
        }
        uint64_t read = atomic_load_explicit(&direct->read, memory_order_acquire);
        uint64_t written = atomic_load_explicit(&direct->written, memory_order_relaxed);
        uint64_t deadline = atomic_load_explicit(&direct->audio_deadline, memory_order_relaxed);
        uint64_t delayed = deadline > now ? (uint64_t)ceil((double)(deadline - now) / direct->ticks_per_frame) : 0;
        *frames = written - read + (delayed < read ? delayed : read);
        return noErr;
    }

    SharedOutput *shared = &output->shared;
    uint64_t pending = atomic_load_explicit(&shared->pending, memory_order_relaxed);
    if (shared->started) {
        UInt32 running = 0;
        UInt32 size = sizeof(running);
        OSStatus status = AudioQueueGetProperty(shared->queue, kAudioQueueProperty_IsRunning, &running, &size);
        if (status) return status;
        if (shared->draining && !running && pending == 0) {
            *frames = 0;
            return noErr;
        }
        AudioTimeStamp time = {0};
        if (running && !AudioQueueGetCurrentTime(shared->queue, NULL, &time, NULL) &&
            (time.mFlags & kAudioTimeStampSampleTimeValid) && time.mSampleTime >= 0 &&
            time.mSampleTime < (double)shared->submitted) {
            uint64_t timed = shared->submitted - (uint64_t)time.mSampleTime;
            if (timed > pending) pending = timed;
        }
        // Buffer callbacks can return all buffers before the queue has drained.
        if (shared->draining && !pending) pending = 1;

        uint64_t now = AudioGetCurrentHostTime();
        uint64_t progress = shared->submitted - pending;
        if (!pending || progress != shared->played_at_check) {
            shared->played_at_check = progress;
            shared->last_progress = now;
        } else if (now - shared->last_progress > (uint64_t)(AudioGetHostClockFrequency() * 3)) {
            return kAudioHardwareNotRunningError;
        }
    }
    *frames = pending + shared->offset;
    return noErr;
}

OSStatus bitstream_audio_reuse(AudioOutput *output, UInt32 follows_default) {
    if (!output->exclusive) return kAudioHardwareUnsupportedOperationError;
    if (follows_default) {
        AudioObjectID device = 0;
        OSStatus status = bitstream_audio_default(&device);
        if (status || device != output->device) return status ? status : kAudioHardwareBadDeviceError;
    }
    OSStatus status = verify_direct(output);
    if (status) return status;

    DirectOutput *direct = &output->direct;
    // The worker is the sole writer and the callback is the sole reader. Let the
    // callback skip queued samples before the worker starts writing the new track.
    uint64_t written = atomic_load_explicit(&direct->written, memory_order_relaxed);
    atomic_store_explicit(&direct->discard_through, written, memory_order_release);

    // Samples already handed to the device still count against the previous track.
    uint64_t end = AudioGetCurrentHostTime() + (uint64_t)(AudioGetHostClockFrequency() / 2);
    do {
        uint64_t padding = 0;
        status = bitstream_audio_padding(output, &padding);
        if (status || !padding) return status;
        nanosleep(&(struct timespec){.tv_nsec = 1000000}, NULL);
    } while (AudioGetCurrentHostTime() < end);
    return kAudioHardwareNotRunningError;
}
