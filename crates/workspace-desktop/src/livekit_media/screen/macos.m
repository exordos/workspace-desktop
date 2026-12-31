// Получает разрешение от системного выбора и держит один поток ScreenCaptureKit.
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <CoreGraphics/CoreGraphics.h>

// Состояния опроса совпадают с кодами адаптера Rust.
typedef NS_ENUM(int, WSCaptureResult) {
    WSWaiting, WSFrame, WSCancelled, WSFailed,
};

typedef void (*WSFrameHandler)(void *, const uint8_t *, int, int, uint32_t);

API_AVAILABLE(macos(14.0))
@interface WSScreenCapture : NSObject <SCContentSharingPickerObserver, SCStreamOutput, SCStreamDelegate>
@property(nonatomic) SCStream *stream;
@property(nonatomic) SCContentSharingPickerConfiguration *previousConfig;
@property(nonatomic) dispatch_queue_t framesQueue;
@property(nonatomic) WSCaptureResult status;
@property(nonatomic) BOOL stopped;
@property(nonatomic) CGWindowID windowID;
// Буфер живёт, пока его держит система или этот адаптер.
@property(nonatomic, assign) CMSampleBufferRef latest;
- (void)begin;
- (void)end;
- (WSCaptureResult)read:(WSFrameHandler)handler context:(void *)context pixels:(BOOL)pixels;
@end

@implementation WSScreenCapture

// Показывает выбор с доступом к одному окну или одному дисплею.
- (void)begin {
    SCContentSharingPicker *picker = SCContentSharingPicker.sharedPicker;
    self.previousConfig = picker.defaultConfiguration;
    SCContentSharingPickerConfiguration *config = [self.previousConfig copy];
    config.allowedPickerModes = SCContentSharingPickerModeSingleDisplay | SCContentSharingPickerModeSingleWindow;
    config.allowsChangingSelectedContent = NO;
    picker.defaultConfiguration = config;
    self.framesQueue = dispatch_queue_create("com.exordos.workspace.screen-frames", DISPATCH_QUEUE_SERIAL);
    [picker addObserver:self];
    picker.active = YES;
    [picker present];
}

// Убирает текущие пиксели и сообщает потоку Rust, что источник исчез.
- (void)finish:(WSCaptureResult)result {
    @synchronized (self) {
        if (self.stopped || self.status == WSFailed || self.status == WSCancelled) return;
        self.status = result;
        if (self.latest) CFRelease(self.latest);
        self.latest = NULL;
    }
}

// Закрывает системный диалог, поток и ссылку на его последний кадр.
- (void)end {
    @synchronized (self) {
        self.stopped = YES;
        if (self.latest) CFRelease(self.latest);
        self.latest = NULL;
    }
    SCContentSharingPicker *picker = SCContentSharingPicker.sharedPicker;
    [picker removeObserver:self];
    picker.active = NO;
    picker.defaultConfiguration = self.previousConfig;
    if (self.stream) {
        [self.stream removeStreamOutput:self type:SCStreamOutputTypeScreen error:NULL];
        [self.stream stopCaptureWithCompletionHandler:nil];
        self.stream = nil;
    }
}

// Начинает захват только с фильтром, который выбрал пользователь в macOS.
- (void)contentSharingPicker:(SCContentSharingPicker *)picker didUpdateWithFilter:(SCContentFilter *)filter forStream:(SCStream *)stream {
    dispatch_async(dispatch_get_main_queue(), ^{
        if (self.stopped) return;
        if (stream || self.stream) {
            [self finish:WSFailed];
            return;
        }
        if (@available(macOS 15.2, *)) {
            if (filter.style == SCShareableContentStyleWindow) {
                @synchronized (self) { self.windowID = filter.includedWindows.firstObject.windowID; }
            }
        }
        CGSize size = filter.contentRect.size;
        CGFloat width = size.width * filter.pointPixelScale;
        CGFloat height = size.height * filter.pointPixelScale;
        if (width < 2 || height < 2) { [self finish:WSFailed]; return; }
        CGFloat scale = MIN(1, MIN(1280 / width, 720 / height));
        SCStreamConfiguration *configuration = [SCStreamConfiguration new];
        configuration.width = MAX(2, (size_t)floor(width * scale));
        configuration.height = MAX(2, (size_t)floor(height * scale));
        configuration.minimumFrameInterval = CMTimeMake(1, 10);
        configuration.pixelFormat = kCVPixelFormatType_32BGRA;
        configuration.showsCursor = YES;
        configuration.ignoreShadowsSingleWindow = YES;
        self.stream = [[SCStream alloc] initWithFilter:filter configuration:configuration delegate:self];
        [picker setConfiguration:picker.defaultConfiguration forStream:self.stream];
        if (![self.stream addStreamOutput:self type:SCStreamOutputTypeScreen sampleHandlerQueue:self.framesQueue error:NULL]) {
            [self finish:WSFailed];
            return;
        }
        [self.stream startCaptureWithCompletionHandler:^(NSError *error) {
            if (error) [self finish:WSFailed];
        }];
    });
}

// Отличает закрытие системного выбора от недоступного источника.
- (void)contentSharingPicker:(SCContentSharingPicker *)picker didCancelForStream:(SCStream *)stream {
    if (stream == nil) [self finish:WSCancelled];
}

// Сообщает, что система не смогла открыть выбор.
- (void)contentSharingPickerStartDidFailWithError:(NSError *)error { [self finish:WSFailed]; }

// Закрытие окна или остановка из меню macOS могут завершить системный поток.
- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error { [self finish:WSFailed]; }

// Сохраняет последний пригодный кадр и обрабатывает сигналы об исчезновении источника.
- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type {
    if (type != SCStreamOutputTypeScreen) return;
    NSArray *attachments = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample, false);
    NSNumber *state = attachments.firstObject[SCStreamFrameInfoStatus];
    if (!state) return;
    switch (state.integerValue) {
        case SCFrameStatusBlank:
        case SCFrameStatusStopped:
        case SCFrameStatusSuspended:
            [self finish:WSFailed];
            break;
        case SCFrameStatusComplete:
        case SCFrameStatusStarted:
            if (!CMSampleBufferGetImageBuffer(sample)) break;
            @synchronized (self) {
                if (self.stopped || self.status == WSCancelled || self.status == WSFailed) break;
                if (self.latest) CFRelease(self.latest);
                self.latest = (CMSampleBufferRef)CFRetain(sample);
                self.status = WSFrame;
            }
            break;
        default: break;
    }
}

// Читает видимую часть кадра. Пиксели остаются доступны только до возврата из функции.
- (WSCaptureResult)read:(WSFrameHandler)handler context:(void *)context pixels:(BOOL)pixels {
    @synchronized (self) {
        if (self.status != WSFrame) return self.status;
        if (self.windowID) {
            NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(kCGWindowListOptionIncludingWindow, self.windowID));
            if (windows.count == 0) return WSFailed;
        }
        CVPixelBufferRef buffer = CMSampleBufferGetImageBuffer(self.latest);
        size_t width = CVPixelBufferGetWidth(buffer);
        size_t height = CVPixelBufferGetHeight(buffer);
        NSArray *attachments = (__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(self.latest, false);
        NSDictionary *metadata = attachments.firstObject;
        CGRect bounds = CGRectMake(0, 0, width, height);
        CGRect content;
        NSDictionary *rect = metadata[SCStreamFrameInfoBoundingRect] ?: metadata[SCStreamFrameInfoContentRect];
        if (rect && CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)rect, &content) && !CGRectIsEmpty(content)) {
            CGFloat scale = [metadata[SCStreamFrameInfoScaleFactor] doubleValue];
            if (scale <= 0) scale = 1;
            bounds = CGRectIntersection(bounds, CGRectIntegral(CGRectApplyAffineTransform(content, CGAffineTransformMakeScale(scale, scale))));
        }
        if (CGRectIsNull(bounds) || bounds.size.width < 2 || bounds.size.height < 2) return WSFailed;
        if (!pixels) {
            handler(context, NULL, (int)bounds.size.width, (int)bounds.size.height, 0);
            return WSFrame;
        }
        if (CVPixelBufferLockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly) != kCVReturnSuccess) return WSFailed;
        const uint8_t *base = CVPixelBufferGetBaseAddress(buffer);
        size_t stride = CVPixelBufferGetBytesPerRow(buffer);
        if (base) {
            base += (size_t)bounds.origin.y * stride + (size_t)bounds.origin.x * 4;
            handler(context, base, (int)bounds.size.width, (int)bounds.size.height, (uint32_t)stride);
        }
        CVPixelBufferUnlockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly);
        return base ? WSFrame : WSFailed;
    }
}
@end

// Открывает picker на главном потоке, где macOS обрабатывает интерфейс.
void *workspace_screen_start(void) {
    if (@available(macOS 14.0, *)) {
        __block WSScreenCapture *capture;
        dispatch_sync(dispatch_get_main_queue(), ^{
            capture = [WSScreenCapture new];
            [capture begin];
        });
        return (__bridge_retained void *)capture;
    }
    return NULL;
}

// Опрос последнего кадра выполняет поток захвата Rust.
int workspace_screen_read(void *capture, WSFrameHandler handler, void *context, bool pixels) {
    @autoreleasepool {
        if (@available(macOS 14.0, *)) {
            return [(__bridge WSScreenCapture *)capture read:handler context:context pixels:pixels];
        }
        return WSFailed;
    }
}

// Закрывает системный выбор и отпускает объект после удаления наблюдателя.
void workspace_screen_stop(void *capture) {
    if (@available(macOS 14.0, *)) {
        WSScreenCapture *owned = (__bridge_transfer WSScreenCapture *)capture;
        dispatch_sync(dispatch_get_main_queue(), ^{ [owned end]; });
    }
}
