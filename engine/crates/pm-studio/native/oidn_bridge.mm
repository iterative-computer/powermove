// Minimal Metal bridge for zero-copy GPU Open Image Denoise sharing wgpu's
// MTLCommandQueue without any CPU readback or upload.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <cstdint>

extern "C" void *studio_oidn_metal_alloc_buffer(void *rawDevice, size_t bytes) {
    @autoreleasepool {
        id<MTLDevice> device = (__bridge id<MTLDevice>)rawDevice;
        id<MTLBuffer> buf = [device newBufferWithLength:bytes options:MTLResourceStorageModePrivate];
        return (__bridge_retained void *)buf;
    }
}

extern "C" void studio_oidn_metal_free_buffer(void *rawBuffer) {
    @autoreleasepool {
        if (rawBuffer) {
            id<MTLBuffer> buf = (__bridge_transfer id<MTLBuffer>)rawBuffer;
            (void)buf;
        }
    }
}

extern "C" bool studio_oidn_metal_blit_in(
    void *rawQueue,
    void *rawTex0, void *rawTex1, void *rawTex2,
    void *rawBuf0, void *rawBuf1, void *rawBuf2,
    unsigned width, unsigned height
) {
    @autoreleasepool {
        id<MTLCommandQueue> queue = (__bridge id<MTLCommandQueue>)rawQueue;
        id<MTLCommandBuffer> cmd = [queue commandBuffer];
        id<MTLBlitCommandEncoder> blit = [cmd blitCommandEncoder];
        NSUInteger bpr = (NSUInteger)width * 16;
        NSUInteger bpi = bpr * (NSUInteger)height;
        MTLSize size = MTLSizeMake(width, height, 1);
        MTLOrigin origin = MTLOriginMake(0, 0, 0);
        void *texs[3] = {rawTex0, rawTex1, rawTex2};
        void *bufs[3] = {rawBuf0, rawBuf1, rawBuf2};
        for (int i = 0; i < 3; ++i) {
            [blit copyFromTexture:(__bridge id<MTLTexture>)texs[i]
                      sourceSlice:0
                      sourceLevel:0
                     sourceOrigin:origin
                       sourceSize:size
                         toBuffer:(__bridge id<MTLBuffer>)bufs[i]
                destinationOffset:0
           destinationBytesPerRow:bpr
         destinationBytesPerImage:bpi];
        }
        [blit endEncoding];
        [cmd commit];
        return cmd.status != MTLCommandBufferStatusError;
    }
}

extern "C" bool studio_oidn_metal_blit_in_one(
    void *rawQueue,
    void *rawTex,
    void *rawBuf,
    unsigned width, unsigned height
) {
    @autoreleasepool {
        id<MTLCommandQueue> queue = (__bridge id<MTLCommandQueue>)rawQueue;
        id<MTLCommandBuffer> cmd = [queue commandBuffer];
        id<MTLBlitCommandEncoder> blit = [cmd blitCommandEncoder];
        NSUInteger bpr = (NSUInteger)width * 16;
        NSUInteger bpi = bpr * (NSUInteger)height;
        MTLSize size = MTLSizeMake(width, height, 1);
        MTLOrigin origin = MTLOriginMake(0, 0, 0);
        [blit copyFromTexture:(__bridge id<MTLTexture>)rawTex
                  sourceSlice:0
                  sourceLevel:0
                 sourceOrigin:origin
                   sourceSize:size
                     toBuffer:(__bridge id<MTLBuffer>)rawBuf
            destinationOffset:0
       destinationBytesPerRow:bpr
     destinationBytesPerImage:bpi];
        [blit endEncoding];
        [cmd commit];
        return cmd.status != MTLCommandBufferStatusError;
    }
}

extern "C" bool studio_oidn_metal_blit_out(
    void *rawQueue,
    void *rawBuf,
    void *rawTex,
    unsigned width, unsigned height
) {
    @autoreleasepool {
        id<MTLCommandQueue> queue = (__bridge id<MTLCommandQueue>)rawQueue;
        id<MTLCommandBuffer> cmd = [queue commandBuffer];
        id<MTLBlitCommandEncoder> blit = [cmd blitCommandEncoder];
        NSUInteger bpr = (NSUInteger)width * 16;
        NSUInteger bpi = bpr * (NSUInteger)height;
        MTLSize size = MTLSizeMake(width, height, 1);
        MTLOrigin origin = MTLOriginMake(0, 0, 0);
        [blit copyFromBuffer:(__bridge id<MTLBuffer>)rawBuf
                sourceOffset:0
           sourceBytesPerRow:bpr
         sourceBytesPerImage:bpi
                  sourceSize:size
                   toTexture:(__bridge id<MTLTexture>)rawTex
            destinationSlice:0
            destinationLevel:0
           destinationOrigin:origin];
        [blit endEncoding];
        [cmd commit];
        return cmd.status != MTLCommandBufferStatusError;
    }
}
