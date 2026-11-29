#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#include <stdlib.h>
#include <string.h>

static char *copy_string(NSString *value) { return strdup(value.UTF8String ?: ""); }
// Returned strings are malloc-owned. The Rust boundary always calls explorer_free.
void explorer_free(char *value) { free(value); }
double explorer_double_click_interval(void) { return NSEvent.doubleClickInterval; }
char *explorer_trash(const char *path, char **error) {
    @autoreleasepool {
        NSString *name = [[NSFileManager defaultManager] stringWithFileSystemRepresentation:path length:strlen(path)];
        NSURL *result = nil; NSError *failure = nil;
        if (![[NSFileManager defaultManager] trashItemAtURL:[NSURL fileURLWithPath:name] resultingItemURL:&result error:&failure]) {
            *error = copy_string(failure.localizedDescription); return NULL;
        }
        if (!result) { *error=copy_string(@"Trash did not return the resulting item URL."); return NULL; }
        return strdup(result.fileSystemRepresentation);
    }
}
long explorer_clipboard_write(const char **paths, size_t count) {
    @autoreleasepool {
        NSMutableArray *urls = [NSMutableArray array];
        for (size_t i=0;i<count;i++) {
            NSString *p = [[NSFileManager defaultManager] stringWithFileSystemRepresentation:paths[i] length:strlen(paths[i])];
            [urls addObject:[NSURL fileURLWithPath:p]];
        }
        NSPasteboard *board = NSPasteboard.generalPasteboard;
        [board clearContents]; [board writeObjects:urls]; return board.changeCount;
    }
}
long explorer_clipboard_version(void) { return NSPasteboard.generalPasteboard.changeCount; }
char *explorer_clipboard_read(void) {
    @autoreleasepool {
        NSArray *urls = [NSPasteboard.generalPasteboard readObjectsForClasses:@[NSURL.class] options:@{NSPasteboardURLReadingFileURLsOnlyKey:@YES}];
        NSMutableString *out = [NSMutableString string];
        for (NSURL *url in urls) {
            const unsigned char *bytes = (const unsigned char *)url.fileSystemRepresentation;
            for (size_t i=0;i<strlen((const char *)bytes);i++) [out appendFormat:@"%02x",bytes[i]];
            [out appendString:@"\n"];
        }
        return copy_string(out);
    }
}

// Launch Services supplies the applications registered for this document type.
char *explorer_open_with_applications(const char *path) {
    @autoreleasepool {
        NSString *p=[[NSFileManager defaultManager] stringWithFileSystemRepresentation:path length:strlen(path)];
        NSURL *url=[NSURL fileURLWithPath:p];
        NSWorkspace *workspace=NSWorkspace.sharedWorkspace;
        NSURL *preferred=[workspace URLForApplicationToOpenURL:url];
        NSMutableArray<NSURL *> *applications=[NSMutableArray array];
        if (preferred) [applications addObject:preferred];
        for (NSURL *app in [workspace URLsForApplicationsToOpenURL:url]) if (![applications containsObject:app]) [applications addObject:app];
        NSMutableString *out=[NSMutableString string];
        for (NSURL *app in applications) {
            const unsigned char *bytes=(const unsigned char *)app.fileSystemRepresentation;
            for (size_t i=0;i<strlen((const char *)bytes);i++) [out appendFormat:@"%02x",bytes[i]];
            [out appendString:@"\n"];
        }
        return copy_string(out);
    }
}

@interface ExplorerDragSource : NSObject <NSDraggingSource>
@end
@implementation ExplorerDragSource
- (NSDragOperation)draggingSession:(NSDraggingSession *)session sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
    return NSDragOperationCopy;
}
@end

// AppKit owns the OS drag. Schedule it after GPUI releases its App borrow.
int explorer_begin_file_drag(void *viewPointer, const char **paths, size_t count) {
    @autoreleasepool {
        NSView *view=(__bridge NSView *)viewPointer;
        NSEvent *event=NSApplication.sharedApplication.currentEvent;
        if (!view || !event || !count || (event.type!=NSEventTypeLeftMouseDragged && event.type!=NSEventTypeLeftMouseDown)) return 0;
        NSMutableArray<NSDraggingItem *> *items=[NSMutableArray array];
        NSMutableArray<NSString *> *filenames=[NSMutableArray array];
        NSPoint point=[view convertPoint:event.locationInWindow fromView:nil];
        for (size_t i=0;i<count;i++) {
            NSString *path=[[NSFileManager defaultManager] stringWithFileSystemRepresentation:paths[i] length:strlen(paths[i])];
            NSURL *url=[NSURL fileURLWithPath:path];
            [filenames addObject:path];
            NSDraggingItem *item=[[NSDraggingItem alloc] initWithPasteboardWriter:url];
            NSImage *image=[NSWorkspace.sharedWorkspace iconForFile:path];
            image.size=NSMakeSize(32,32);
            [item setDraggingFrame:NSMakeRect(point.x,point.y,32,32) contents:image];
            [items addObject:item];
        }
        static ExplorerDragSource *source;
        if (!source) source=[ExplorerDragSource new];
        dispatch_async(dispatch_get_main_queue(), ^{
            if (view.window && (NSEvent.pressedMouseButtons & 1)) {
                NSDraggingSession *session=[view beginDraggingSessionWithItems:items event:event source:source];
                // GPUI 0.2.2 reads the legacy aggregate file-list type on drops.
                [session.draggingPasteboard setPropertyList:filenames forType:NSFilenamesPboardType];
                session.animatesToStartingPositionsOnCancelOrFail=YES;
                session.draggingFormation=NSDraggingFormationStack;
            }
        });
        return 1;
    }
}
