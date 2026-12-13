// Native macOS AVFoundation video + audio decoder bridge for Plumo.
// Outputs BGRA8 frames directly (matching GPUI RenderImage) and PCM f32 audio.

#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <Foundation/Foundation.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    AVURLAsset *asset;
    AVAssetReader *reader;
    AVAssetReaderTrackOutput *video_out;
    AVAssetReaderTrackOutput *audio_out;
    uint32_t width;
    uint32_t height;
    double duration_sec;
    uint32_t audio_channels;
    uint32_t audio_rate;
} PlumoAvHandle;

static int setup_reader(PlumoAvHandle *h, double start_sec) {
    if (h->reader) {
        [h->reader cancelReading];
        h->reader = nil;
        h->video_out = nil;
        h->audio_out = nil;
    }

    NSError *err = nil;
    AVAssetReader *reader = [[AVAssetReader alloc] initWithAsset:h->asset error:&err];
    if (!reader || err) {
        return 0;
    }
    if (start_sec > 0.0) {
        CMTime start = CMTimeMakeWithSeconds(start_sec, 600);
        reader.timeRange = CMTimeRangeMake(start, kCMTimePositiveInfinity);
    }

    NSArray<AVAssetTrack *> *vtracks = [h->asset tracksWithMediaType:AVMediaTypeVideo];
    if (vtracks.count == 0) {
        return 0;
    }
    AVAssetTrack *vtrack = vtracks[0];
    NSDictionary *vsettings = @{
        (id)kCVPixelBufferPixelFormatTypeKey : @(kCVPixelFormatType_32BGRA)
    };
    AVAssetReaderTrackOutput *vout =
        [[AVAssetReaderTrackOutput alloc] initWithTrack:vtrack outputSettings:vsettings];
    vout.alwaysCopiesSampleData = NO;
    if (![reader canAddOutput:vout]) {
        return 0;
    }
    [reader addOutput:vout];

    AVAssetReaderTrackOutput *aout = nil;
    NSArray<AVAssetTrack *> *atracks = [h->asset tracksWithMediaType:AVMediaTypeAudio];
    if (atracks.count > 0) {
        AVAssetTrack *atrack = atracks[0];
        NSDictionary *asettings = @{
            AVFormatIDKey : @(kAudioFormatLinearPCM),
            AVLinearPCMBitDepthKey : @(32),
            AVLinearPCMIsFloatKey : @YES,
            AVLinearPCMIsBigEndianKey : @NO,
            AVLinearPCMIsNonInterleaved : @NO,
            AVNumberOfChannelsKey : @(2),
            AVSampleRateKey : @(44100.0)
        };
        AVAssetReaderTrackOutput *cand =
            [[AVAssetReaderTrackOutput alloc] initWithTrack:atrack outputSettings:asettings];
        cand.alwaysCopiesSampleData = NO;
        if ([reader canAddOutput:cand]) {
            [reader addOutput:cand];
            aout = cand;
            h->audio_channels = 2;
            h->audio_rate = 44100;
        }
    }

    if (![reader startReading]) {
        return 0;
    }
    h->reader = reader;
    h->video_out = vout;
    h->audio_out = aout;
    return 1;
}

void *plumo_av_open(
    const char *path,
    uint32_t *out_w,
    uint32_t *out_h,
    double *out_duration,
    uint32_t *out_audio_ch,
    uint32_t *out_audio_rate
) {
    @autoreleasepool {
        if (!path) return NULL;
        NSString *nsPath = [NSString stringWithUTF8String:path];
        NSURL *url = [NSURL fileURLWithPath:nsPath];
        AVURLAsset *asset = [AVURLAsset URLAssetWithURL:url options:nil];
        if (!asset) return NULL;

        NSArray<AVAssetTrack *> *vtracks = [asset tracksWithMediaType:AVMediaTypeVideo];
        if (vtracks.count == 0) return NULL;
        AVAssetTrack *vtrack = vtracks[0];
        CGSize natural = vtrack.naturalSize;
        CGAffineTransform xf = vtrack.preferredTransform;
        CGSize size = CGSizeApplyAffineTransform(natural, xf);
        uint32_t w = (uint32_t)fabs(size.width);
        uint32_t h = (uint32_t)fabs(size.height);
        if (w == 0 || h == 0) return NULL;

        double dur = CMTimeGetSeconds(asset.duration);
        if (isnan(dur) || dur < 0.0) dur = 0.0;

        PlumoAvHandle *handle = (PlumoAvHandle *)calloc(1, sizeof(PlumoAvHandle));
        handle->asset = asset;
        handle->width = w;
        handle->height = h;
        handle->duration_sec = dur;

        if (!setup_reader(handle, 0.0)) {
            free(handle);
            return NULL;
        }

        if (out_w) *out_w = w;
        if (out_h) *out_h = h;
        if (out_duration) *out_duration = dur;
        if (out_audio_ch) *out_audio_ch = handle->audio_channels;
        if (out_audio_rate) *out_audio_rate = handle->audio_rate;
        return (void *)handle;
    }
}

int plumo_av_seek(void *ptr, double target_sec) {
    @autoreleasepool {
        if (!ptr) return 0;
        PlumoAvHandle *h = (PlumoAvHandle *)ptr;
        return setup_reader(h, target_sec);
    }
}

// Returns 1 if a frame was copied into `out_bgra`, 0 on EOF/error.
int plumo_av_read_video(void *ptr, uint8_t *out_bgra, size_t cap, double *out_pts) {
    @autoreleasepool {
        if (!ptr || !out_bgra) return 0;
        PlumoAvHandle *h = (PlumoAvHandle *)ptr;
        if (!h->video_out) return 0;

        CMSampleBufferRef sample = [h->video_out copyNextSampleBuffer];
        if (!sample) return 0;

        CMTime pts = CMSampleBufferGetPresentationTimeStamp(sample);
        double sec = CMTimeGetSeconds(pts);
        if (isnan(sec) || sec < 0.0) sec = 0.0;
        if (out_pts) *out_pts = sec;

        CVImageBufferRef img = CMSampleBufferGetImageBuffer(sample);
        int ok = 0;
        if (img) {
            CVPixelBufferLockBaseAddress(img, kCVPixelBufferLock_ReadOnly);
            size_t width = CVPixelBufferGetWidth(img);
            size_t height = CVPixelBufferGetHeight(img);
            size_t bpr = CVPixelBufferGetBytesPerRow(img);
            uint8_t *base = (uint8_t *)CVPixelBufferGetBaseAddress(img);
            size_t row_bytes = width * 4;
            if (base && row_bytes * height <= cap) {
                for (size_t y = 0; y < height; y++) {
                    memcpy(out_bgra + y * row_bytes, base + y * bpr, row_bytes);
                }
                ok = 1;
            }
            CVPixelBufferUnlockBaseAddress(img, kCVPixelBufferLock_ReadOnly);
        }
        CFRelease(sample);
        return ok;
    }
}

// Returns number of f32 samples copied into `out_pcm`, or 0 on EOF / no audio.
size_t plumo_av_read_audio(void *ptr, float *out_pcm, size_t max_floats) {
    @autoreleasepool {
        if (!ptr || !out_pcm || max_floats == 0) return 0;
        PlumoAvHandle *h = (PlumoAvHandle *)ptr;
        if (!h->audio_out) return 0;

        CMSampleBufferRef sample = [h->audio_out copyNextSampleBuffer];
        if (!sample) return 0;

        size_t copied = 0;
        CMBlockBufferRef block = CMSampleBufferGetDataBuffer(sample);
        if (block) {
            size_t total = CMBlockBufferGetDataLength(block);
            size_t bytes = total;
            if (bytes > max_floats * sizeof(float)) {
                bytes = max_floats * sizeof(float);
            }
            if (bytes > 0 && CMBlockBufferCopyDataBytes(block, 0, bytes, out_pcm) == kCMBlockBufferNoErr) {
                copied = bytes / sizeof(float);
            }
        }
        CFRelease(sample);
        return copied;
    }
}

void plumo_av_close(void *ptr) {
    @autoreleasepool {
        if (!ptr) return;
        PlumoAvHandle *h = (PlumoAvHandle *)ptr;
        if (h->reader) {
            [h->reader cancelReading];
        }
        h->reader = nil;
        h->video_out = nil;
        h->audio_out = nil;
        h->asset = nil;
        free(h);
    }
}
