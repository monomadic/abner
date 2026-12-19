// Open With / double-click support. LaunchServices delivers an opened
// document as an Apple Event to the NSApplicationDelegate, never as argv,
// so a plist that lists video types is only half the feature — without a
// handler the app would launch to an empty window (or, worse, AppKit's
// default NSDocumentController answers the event with "Abner cannot open
// files in the “MPEG-4 movie” format").
//
// winit 0.30 registers its OWN application delegate and panics if it finds
// a different one installed ("tried to get a delegate that was not the one
// Winit has registered", app_state.rs — replacing it was switchblade's
// first cut and aborted at launch; the platform doc's "winit registers no
// delegate" guarantee is 0.31+). So instead of swapping the delegate, this
// grafts the one method it lacks onto winit's delegate CLASS via
// class_addMethod: `application:openURLs:` is the modern (10.13+) delivery
// for the odoc event, covering both a cold launch and an open into a
// running app, and AppKit checks respondsToSelector at finishLaunching —
// so the graft must happen before the run loop starts. Each file path is
// handed to the Rust callback; batching back into one drop happens on the
// Rust side (open.rs), same as drag-in. (switchblade's open_shim.m.)

#import <AppKit/AppKit.h>
#import <objc/runtime.h>

// Keep AppKit actions out of the Rust app's mutable event-loop borrow. The
// callbacks queue a request; Rust applies it on the loop and then supplies
// the actual state (checkmarks, enabled items) through ab_sync_menus.
typedef void (*AbViewCallback)(uint64_t owner, int mode);
typedef void (*AbMenuCallback)(uint64_t owner, int action);
static AbViewCallback ab_view_cb = NULL;
static AbMenuCallback ab_menu_cb = NULL;
static char ab_owner_key;
static uint64_t ab_menu_owner(void) {
    return [objc_getAssociatedObject(NSApp.mainWindow, &ab_owner_key) unsignedLongLongValue];
}

void ab_register_document(void *raw_view, uint64_t owner) {
    NSWindow *window = ((__bridge NSView *)raw_view).window;
    objc_setAssociatedObject(window, &ab_owner_key, @(owner), OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    window.excludedFromWindowsMenu = NO;
    [NSApp addWindowsItem:window title:window.title filename:NO];
}
@interface AbMenuTarget : NSObject
- (void)selectMode:(NSMenuItem *)sender;
- (void)menuAction:(NSMenuItem *)sender;
@end
@implementation AbMenuTarget
- (void)selectMode:(NSMenuItem *)sender {
    if (ab_view_cb != NULL) ab_view_cb(ab_menu_owner(), (int)sender.tag);
}
- (void)menuAction:(NSMenuItem *)sender {
    if (ab_menu_cb != NULL) ab_menu_cb(ab_menu_owner(), (int)sender.tag);
}
@end

// Menu action tags — mirrored by open.rs's MenuAction.
enum { AB_MENU_OPEN = 1, AB_MENU_REVEAL = 2, AB_MENU_EXPORT = 3, AB_MENU_CLOSE = 4, AB_MENU_COPY_FRAME = 5, AB_MENU_COPY_PATHNAME = 6,
       AB_MENU_MASK_IMPORT = 7, AB_MENU_MASK_EXPORT = 8, AB_MENU_MASK_CLEAR = 9, AB_MENU_MASK_AUTODETECT = 10,
       AB_MENU_COPY_FILE = 11, AB_MENU_UNDO = 12, AB_MENU_REDO = 13, AB_MENU_SAVE_IN_PLACE = 14,
       AB_MENU_RESTORE_PIPELINE = 15, AB_MENU_SAVE_PIPELINE = 16, AB_MENU_SAVE_PACKAGE = 17 };

static NSMenuItem *ab_item(NSMenu *menu, NSString *title, SEL action, NSString *key,
                           NSEventModifierFlags mods, NSInteger tag, id target) {
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title action:action keyEquivalent:key];
    item.keyEquivalentModifierMask = mods;
    item.target = target;
    item.tag = tag;
    [menu addItem:item];
    return item;
}

static void ab_add_menu(NSMenu *bar, NSMenu *menu, NSInteger at) {
    NSMenuItem *heading = [[NSMenuItem alloc] initWithTitle:menu.title action:nil keyEquivalent:@""];
    heading.submenu = menu;
    [bar insertItem:heading atIndex:MIN(at, bar.numberOfItems)];
}

// File · Edit · View · Frame · Mask, after winit's application menu. Built once; every
// call re-derives the enabled/checked state from the app, never from clicks.
// `mask`: -1 hides the Mask menu (not painting a mask), otherwise bit 0 ticks
// Autodetect and bit 1 says the items can act now.
void ab_sync_menus(int mode, bool has_clips, bool can_export, bool can_save_in_place, bool can_restore_pipeline, bool can_undo, bool can_redo, int mask, AbViewCallback view_cb, AbMenuCallback menu_cb) {
    static NSMenu *file = nil, *edit = nil, *view = nil, *frame = nil, *mask_menu = nil;
    static NSMenuItem *mask_heading = nil;
    static AbMenuTarget *target = nil;
    ab_view_cb = view_cb;
    ab_menu_cb = menu_cb;
    if (view == nil) {
        NSMenu *bar = NSApp.mainMenu;
        if (bar == nil) return; // winit creates the standard application menu.
        target = [AbMenuTarget new];
        NSEventModifierFlags cmd = NSEventModifierFlagCommand;

        file = [[NSMenu alloc] initWithTitle:@"File"];
        file.autoenablesItems = NO;
        ab_item(file, @"Open…", @selector(menuAction:), @"o", cmd, AB_MENU_OPEN, target);
        [file addItem:[NSMenuItem separatorItem]];
        ab_item(file, @"Reveal in Finder", @selector(menuAction:), @"r", cmd | NSEventModifierFlagShift, AB_MENU_REVEAL, target);
        ab_item(file, @"Export", @selector(menuAction:), @"e", cmd, AB_MENU_EXPORT, target);
        // No shortcut on purpose: overwriting the source is only ever chosen.
        ab_item(file, @"Save In Place…", @selector(menuAction:), @"", 0, AB_MENU_SAVE_IN_PLACE, target);
        [file addItem:[NSMenuItem separatorItem]];
        // Shown only while the focused clip carries a pipeline Abner can read.
        ab_item(file, @"Restore Original Pipeline…", @selector(menuAction:), @"", 0, AB_MENU_RESTORE_PIPELINE, target);
        ab_item(file, @"Save Pipeline…", @selector(menuAction:), @"", 0, AB_MENU_SAVE_PIPELINE, target);
        ab_item(file, @"Save Package…", @selector(menuAction:), @"", 0, AB_MENU_SAVE_PACKAGE, target);
        [file addItem:[NSMenuItem separatorItem]];
        ab_item(file, @"Close", @selector(menuAction:), @"w", cmd, AB_MENU_CLOSE, target);

        edit = [[NSMenu alloc] initWithTitle:@"Edit"];
        edit.autoenablesItems = NO;
        ab_item(edit, @"Undo", @selector(menuAction:), @"z", cmd, AB_MENU_UNDO, target);
        ab_item(edit, @"Redo", @selector(menuAction:), @"z", cmd | NSEventModifierFlagShift, AB_MENU_REDO, target);
        [edit addItem:[NSMenuItem separatorItem]];
        ab_item(edit, @"Copy", @selector(menuAction:), @"c", cmd, AB_MENU_COPY_FILE, target);
        ab_item(edit, @"Copy Path", @selector(menuAction:), @"", 0, AB_MENU_COPY_PATHNAME, target);

        view = [[NSMenu alloc] initWithTitle:@"View"];
        view.autoenablesItems = NO;
        NSArray<NSString *> *names = @[@"Sources", @"Timeline", @"Process", @"Mask", @"Crop", @"Export"];
        const NSInteger modes[] = {0, 3, 4, 1, 2, 5};
        for (NSUInteger i = 0; i < names.count; i++) {
            ab_item(view, names[i], @selector(selectMode:), @"", 0, modes[i], target);
        }

        frame = [[NSMenu alloc] initWithTitle:@"Frame"];
        frame.autoenablesItems = NO;
        ab_item(frame, @"Copy Frame as PNG", @selector(menuAction:), @"c", cmd | NSEventModifierFlagShift, AB_MENU_COPY_FRAME, target);

        ab_add_menu(bar, file, 1);
        ab_add_menu(bar, edit, 2);
        ab_add_menu(bar, view, 3);
        ab_add_menu(bar, frame, 4);

        // No key equivalents: the mask editor's own keys are bare letters.
        mask_menu = [[NSMenu alloc] initWithTitle:@"Mask"];
        mask_menu.autoenablesItems = NO;
        ab_item(mask_menu, @"Import…", @selector(menuAction:), @"", 0, AB_MENU_MASK_IMPORT, target);
        ab_item(mask_menu, @"Export…", @selector(menuAction:), @"", 0, AB_MENU_MASK_EXPORT, target);
        [mask_menu addItem:[NSMenuItem separatorItem]];
        ab_item(mask_menu, @"Clear", @selector(menuAction:), @"", 0, AB_MENU_MASK_CLEAR, target);
        [mask_menu addItem:[NSMenuItem separatorItem]];
        ab_item(mask_menu, @"Autodetect", @selector(menuAction:), @"", 0, AB_MENU_MASK_AUTODETECT, target);
        ab_add_menu(bar, mask_menu, 5);
        if (NSApp.windowsMenu == nil) {
            NSMenu *windows = [[NSMenu alloc] initWithTitle:@"Window"];
            ab_item(windows, @"Minimize", @selector(performMiniaturize:), @"m", cmd, 0, nil);
            ab_item(windows, @"Bring All to Front", @selector(arrangeInFront:), @"", 0, 0, NSApp);
            ab_add_menu(bar, windows, 6);
            NSApp.windowsMenu = windows;
        }
        mask_heading = mask_menu.supermenu == bar ? [bar itemAtIndex:[bar indexOfItemWithSubmenu:mask_menu]] : nil;
    }
    for (NSMenuItem *item in file.itemArray) {
        switch (item.tag) {
            case AB_MENU_OPEN: item.enabled = YES; break;
            case AB_MENU_EXPORT: item.enabled = can_export; break;
            case AB_MENU_SAVE_IN_PLACE: item.enabled = can_save_in_place; break;
            case AB_MENU_RESTORE_PIPELINE: item.hidden = !can_restore_pipeline; item.enabled = can_restore_pipeline; break;
            case AB_MENU_CLOSE: item.enabled = YES; break; // on the empty window it quits, like ⌘W
            default: item.enabled = has_clips; break;
        }
    }
    [edit itemWithTag:AB_MENU_UNDO].enabled = can_undo;
    [edit itemWithTag:AB_MENU_REDO].enabled = can_redo;
    [edit itemWithTag:AB_MENU_COPY_FILE].enabled = has_clips;
    [edit itemWithTag:AB_MENU_COPY_PATHNAME].enabled = has_clips;
    for (NSMenuItem *item in view.itemArray) {
        item.enabled = has_clips;
        item.state = item.tag == mode ? NSControlStateValueOn : NSControlStateValueOff;
    }
    for (NSMenuItem *item in frame.itemArray) item.enabled = has_clips;
    // The Mask menu exists only while a mask is being painted.
    mask_heading.hidden = mask < 0;
    for (NSMenuItem *item in mask_menu.itemArray) {
        item.enabled = mask >= 0 && (mask & 2);
        if (item.tag == AB_MENU_MASK_AUTODETECT) {
            item.state = (mask >= 0 && (mask & 1)) ? NSControlStateValueOn : NSControlStateValueOff;
        }
    }
}

// Plain text onto the general pasteboard. Main thread.
void ab_copy_text(const char *text) {
    NSString *string = [NSString stringWithUTF8String:text];
    if (string == nil) return;
    NSPasteboard *pb = [NSPasteboard generalPasteboard];
    [pb clearContents];
    [pb setString:string forType:NSPasteboardTypeString];
}

// Finder consumes a file URL when pasting into a folder.
void ab_copy_file(const char *path) {
    NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
    NSPasteboard *pb = [NSPasteboard generalPasteboard];
    [pb clearContents];
    [pb writeObjects:@[url]];
}

// Encoded PNG bytes onto the general pasteboard. Main thread.
void ab_copy_png(const uint8_t *bytes, size_t len) {
    NSPasteboard *pb = [NSPasteboard generalPasteboard];
    [pb clearContents];
    [pb setData:[NSData dataWithBytes:bytes length:len] forType:NSPasteboardTypePNG];
}

// Select the file in a Finder window.
void ab_reveal_in_finder(const char *path) {
    NSURL *url = [NSURL fileURLWithFileSystemRepresentation:path isDirectory:NO relativeToURL:nil];
    [[NSWorkspace sharedWorkspace] activateFileViewerSelectingURLs:@[url]];
}

typedef void (*AbOpenCallback)(uint64_t owner, const char *const *paths, size_t count);
static AbOpenCallback ab_open_cb = NULL;

static void ab_deliver_urls(uint64_t owner, NSArray<NSURL *> *urls) {
    if (!ab_open_cb || !urls.count) return;
    const char **paths = calloc(urls.count, sizeof(*paths));
    if (!paths) return;
    size_t count = 0;
    for (NSURL *url in urls) {
        if (url.isFileURL && url.fileSystemRepresentation) paths[count++] = url.fileSystemRepresentation;
    }
    ab_open_cb(owner, paths, count);
    free(paths);
}

static void ab_application_open_urls(id self, SEL _cmd, NSApplication *application,
                                     NSArray<NSURL *> *urls) {
    (void)self; (void)_cmd; (void)application;
    ab_deliver_urls(0, urls);
}

// Main thread only, after winit's EventLoop::new (which creates the app and
// installs its delegate) and before the run loop starts. Returns 1 when the
// handler is grafted, 0 when there was no delegate to graft onto, 2 when
// the delegate already implements the selector (a future winit grew its
// own — our callback will never fire; the Rust side logs it).
int ab_install_open_handler(AbOpenCallback cb) {
    ab_open_cb = cb;
    id delegate = [[NSApplication sharedApplication] delegate];
    if (delegate == nil) {
        return 0;
    }
    SEL sel = @selector(application:openURLs:);
    Class cls = object_getClass(delegate);
    if (class_respondsToSelector(cls, sel)) {
        return 2;
    }
    return class_addMethod(cls, sel, (IMP)ab_application_open_urls, "v@:@@") ? 1 : 0;
}

// A non-modal picker feeds the same batch queue as Open With, tagged as an add. Playback and
// redraws continue while it is open. Cancellation makes no model changes.
void ab_choose_files(uint64_t owner) {
    static NSOpenPanel *panel = nil;
    if (panel != nil) { [panel makeKeyAndOrderFront:nil]; return; }
    panel = [NSOpenPanel openPanel];
    panel.canChooseFiles = YES;
    panel.canChooseDirectories = NO;
    panel.allowsMultipleSelection = YES;
    panel.prompt = @"Add sources";
    [panel beginWithCompletionHandler:^(NSModalResponse response) {
        if (response == NSModalResponseOK) {
            ab_deliver_urls(owner, panel.URLs);
        }
        panel = nil;
    }];
}

// Transparent full-size content receives the titlebar's clicks as client input.
// Use AppKit's zoom/restore action and the user's global titlebar preference.
double ab_double_click_interval(void) { return [NSEvent doubleClickInterval]; }

void ab_titlebar_double_click(void *raw_view) {
    NSWindow *window = ((__bridge NSView *)raw_view).window;
    if (window == nil || (window.styleMask & NSWindowStyleMaskFullScreen)) return;
    NSUserDefaults *defaults = [NSUserDefaults standardUserDefaults];
    NSString *action = [defaults stringForKey:@"AppleActionOnDoubleClick"];
    if ([action isEqualToString:@"None"]) return;
    if ([action isEqualToString:@"Minimize"] ||
        (action == nil && [defaults boolForKey:@"AppleMiniaturizeOnDoubleClick"])) {
        [window performMiniaturize:nil];
    } else {
        // With no content-size restriction, AppKit's standard zoom frame fills
        // the usable screen; it also owns restoring the user's previous frame.
        [window performZoom:nil];
    }
}

// With FullSizeContentView the GPU view lies under the titlebar strip, and a
// view that can move the window hands AppKit the strip's gestures: a drag
// moves the window (fine), a double-click zooms it — even on a painted
// button, since the header input view above is not what NSThemeFrame hit
// tests there. Grafting a NO onto winit's view class (never subclassing it)
// takes both away; main.rs drags on a bare-strip press and zooms on its own
// double-click detection. 1 = grafted, 2 = the class already answers.
static BOOL ab_no_move(id self, SEL _cmd) { (void)self; (void)_cmd; return NO; }
int ab_pin_content_view(void *raw_view) {
    NSView *view = (__bridge NSView *)raw_view;
    Class cls = object_getClass(view);
    SEL sel = @selector(mouseDownCanMoveWindow);
    unsigned int count = 0;
    Method *methods = class_copyMethodList(cls, &count);
    BOOL own = NO;
    for (unsigned int i = 0; i < count; i++) {
        if (method_getName(methods[i]) == sel) { own = YES; break; }
    }
    free(methods);
    if (own) return 2;
    return class_addMethod(cls, sel, (IMP)ab_no_move, "B@:") ? 1 : 0;
}

// The full-size GPU view paints beneath AppKit's titlebar. Native titlebar hit
// testing can otherwise turn clicks on painted buttons into zoom/drag gestures.
// Intercept only the actual controls; leave traffic lights and empty background
// to their normal handlers. Never replace or subclass winit's content view.
@interface AbHeaderInputView : NSView
@property(nonatomic, weak) NSView *target;
@property(nonatomic, copy) NSArray<NSValue *> *controlRects;
@end
@implementation AbHeaderInputView
- (BOOL)isOpaque { return NO; }
- (BOOL)acceptsFirstMouse:(NSEvent *)event { return YES; }
- (BOOL)mouseDownCanMoveWindow { return NO; }
- (NSView *)hitTest:(NSPoint)point {
    NSPoint p = [self.target convertPoint:point fromView:self.superview];
    for (NSValue *value in self.controlRects) {
        if (NSPointInRect(p, value.rectValue)) return self;
    }
    return nil;
}
- (void)mouseDown:(NSEvent *)event { [self.target mouseDown:event]; }
- (void)mouseUp:(NSEvent *)event { [self.target mouseUp:event]; }
- (void)mouseDragged:(NSEvent *)event { [self.target mouseDragged:event]; }
- (void)mouseMoved:(NSEvent *)event { [self.target mouseMoved:event]; }
@end
static char ab_header_input_key;
void ab_install_header_input(void *raw_view) {
    NSView *view = (__bridge NSView *)raw_view;
    if (objc_getAssociatedObject(view, &ab_header_input_key)) return;
    NSView *parent = view.window.contentView.superview;
    if (parent == nil) return;
    AbHeaderInputView *input = [[AbHeaderInputView alloc] initWithFrame:parent.bounds];
    input.target = view;
    input.controlRects = @[];
    input.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    [parent addSubview:input positioned:NSWindowAbove relativeTo:nil];
    objc_setAssociatedObject(view, &ab_header_input_key, input, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}
void ab_set_header_controls(void *raw_view, const double *rects, size_t count) {
    NSView *view = (__bridge NSView *)raw_view;
    AbHeaderInputView *input = objc_getAssociatedObject(view, &ab_header_input_key);
    NSMutableArray<NSValue *> *values = [NSMutableArray arrayWithCapacity:count];
    for (size_t i = 0; i < count; i++) {
        const double *r = rects + i * 4;
        [values addObject:[NSValue valueWithRect:NSMakeRect(r[0], r[1], r[2], r[3])]];
    }
    if (![input.controlRects isEqualToArray:values]) input.controlRects = values;
}

// Copy UTF-8 while the autoreleased pasteboard string is alive.
char *ab_paste_text(void) {
    NSString *text = [[NSPasteboard generalPasteboard] stringForType:NSPasteboardTypeString];
    return text ? strdup([text UTF8String]) : NULL;
}
void ab_free_text(char *text) { free(text); }

// The export page owns codec/container choices; this panel only chooses a destination.
char *ab_export_destination(const char *name, const char *directory, bool recovery) {
    NSSavePanel *panel = [NSSavePanel savePanel];
    if (recovery) panel.message = @"Choose an unused filename for the recovered encode.";
    panel.nameFieldStringValue = [NSString stringWithUTF8String:name];
    panel.directoryURL = [NSURL fileURLWithFileSystemRepresentation:directory isDirectory:YES relativeToURL:nil];
    panel.canCreateDirectories = YES;
    if ([panel runModal] != NSModalResponseOK) return NULL;
    return strdup(panel.URL.path.UTF8String);
}

// Mask > Import: one PNG, or NULL when cancelled.
char *ab_choose_png(const char *directory) {
    NSOpenPanel *panel = [NSOpenPanel openPanel];
    panel.canChooseFiles = YES;
    panel.canChooseDirectories = NO;
    panel.allowsMultipleSelection = NO;
    panel.prompt = @"Import mask";
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    panel.allowedFileTypes = @[@"png"]; // the UTType API would pull in another framework
#pragma clang diagnostic pop
    if (directory && directory[0]) {
        panel.directoryURL = [NSURL fileURLWithFileSystemRepresentation:directory isDirectory:YES relativeToURL:nil];
    }
    if ([panel runModal] != NSModalResponseOK) return NULL;
    return strdup(panel.URL.fileSystemRepresentation);
}

char *ab_export_directory(const char *directory) {
    NSOpenPanel *panel = [NSOpenPanel openPanel];
    panel.canChooseDirectories = YES;
    panel.canChooseFiles = NO;
    panel.allowsMultipleSelection = NO;
    panel.canCreateDirectories = YES;
    if (directory && directory[0]) {
        panel.directoryURL = [NSURL fileURLWithPath:[NSString stringWithUTF8String:directory]];
    }
    if ([panel runModal] != NSModalResponseOK) return NULL;
    return strdup(panel.URL.path.UTF8String);
}

bool ab_confirm_save_in_place(const char *name, bool remove) {
    NSAlert *alert = [[NSAlert alloc] init];
    alert.alertStyle = NSAlertStyleWarning;
    alert.messageText = [NSString stringWithFormat:@"Overwrite “%@”?", [NSString stringWithUTF8String:name]];
    alert.informativeText = remove ? @"This permanently removes video and audio outside the trim from the original file. This cannot be undone." : @"Save In Place rewrites the source file's container and metadata. The video and audio streams are copied untouched. The original is replaced only once the new file is complete.";
    [alert addButtonWithTitle:@"Save In Place"];
    [alert addButtonWithTitle:@"Cancel"];
    return [alert runModal] == NSAlertFirstButtonReturn;
}

// A modal warning with a list of lines: what a restored pipeline could not match.
void ab_show_warnings(const char *title, const char *detail) {
    NSAlert *alert = [[NSAlert alloc] init];
    alert.alertStyle = NSAlertStyleWarning;
    alert.messageText = [NSString stringWithUTF8String:title] ?: @"";
    alert.informativeText = [NSString stringWithUTF8String:detail] ?: @"";
    [alert addButtonWithTitle:@"OK"];
    [alert runModal];
}

// Startup recovery runs before winit's first redraw. Keep the synchronous
// job loop, but draw Abner's recovery panel instead of an NSAlert.
@interface ABRecoveryPanel : NSPanel
@end
@implementation ABRecoveryPanel
- (BOOL)canBecomeKeyWindow { return YES; }
- (void)cancelOperation:(id)sender { [NSApp stopModalWithCode:2]; }
- (void)choose:(NSButton *)sender { [NSApp stopModalWithCode:sender.tag]; }
@end

static NSColor *recoveryColor(unsigned rgb) {
    return [NSColor colorWithSRGBRed:(rgb >> 16)/255. green:((rgb >> 8)&255)/255.
                                blue:(rgb&255)/255. alpha:1];
}

static void recoveryLabel(NSView *root, NSString *value, NSRect frame, NSFont *font, unsigned color) {
    NSTextField *field = [NSTextField labelWithString:value];
    field.frame = frame;
    field.font = font;
    field.textColor = recoveryColor(color);
    field.lineBreakMode = NSLineBreakByTruncatingMiddle;
    field.maximumNumberOfLines = 1;
    field.toolTip = value;
    [root addSubview:field];
}

typedef bool (*ABThumbnail)(const char *, unsigned char *, size_t);

int ab_recover_encode(const char *src, const char *dst, bool resume, ABThumbnail thumbnail) {
    NSString *source = @(src), *output = @(dst);
    NSString *action = resume ? @"Resume" : @"Restart";
    ABRecoveryPanel *panel = [[ABRecoveryPanel alloc] initWithContentRect:NSMakeRect(0,0,600,398)
        styleMask:NSWindowStyleMaskBorderless backing:NSBackingStoreBuffered defer:NO];
    panel.opaque = NO;
    panel.backgroundColor = NSColor.clearColor;
    panel.releasedWhenClosed = NO;
    panel.title = [action stringByAppendingString:@" interrupted encode?"];
    NSView *root = panel.contentView;
    root.wantsLayer = YES;
    root.layer.backgroundColor = NSColor.blackColor.CGColor;
    root.layer.cornerRadius = 10;
    root.layer.masksToBounds = YES;
    root.layer.borderWidth = 1;
    root.layer.borderColor = recoveryColor(0x393939).CGColor;
    NSView *body = [[NSView alloc] initWithFrame:NSMakeRect(1,61,598,215)];
    body.wantsLayer = YES;
    body.layer.backgroundColor = recoveryColor(0x171616).CGColor;
    [root addSubview:body];

    NSImageView *preview = [[NSImageView alloc] initWithFrame:NSMakeRect(25,292,172,85)];
    preview.imageScaling = NSImageScaleProportionallyUpOrDown;
    preview.image = NSApp.applicationIconImage;
    [root addSubview:preview];
    // A missing or slow source must never hold up Defer or Cancel.
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
        NSBitmapImageRep *rep = [[NSBitmapImageRep alloc] initWithBitmapDataPlanes:NULL
            pixelsWide:320 pixelsHigh:180 bitsPerSample:8 samplesPerPixel:4 hasAlpha:YES
            isPlanar:NO colorSpaceName:NSDeviceRGBColorSpace bytesPerRow:1280 bitsPerPixel:32];
        if (rep && thumbnail(source.UTF8String, rep.bitmapData, rep.bytesPerPlane)) {
            NSImage *image = [[NSImage alloc] initWithSize:NSMakeSize(320,180)];
            [image addRepresentation:rep];
            [preview performSelectorOnMainThread:@selector(setImage:) withObject:image
                waitUntilDone:NO modes:@[NSModalPanelRunLoopMode, NSDefaultRunLoopMode]];
        }
    });
    NSFont *mono = [NSFont fontWithName:@"JetBrainsMono-Regular" size:11]
        ?: [NSFont monospacedSystemFontOfSize:11 weight:NSFontWeightRegular];
    recoveryLabel(root,panel.title,NSMakeRect(205,349,335,26),
        [NSFont systemFontOfSize:20 weight:NSFontWeightSemibold],0xf4f3ed);
    recoveryLabel(root,@"esc",NSMakeRect(551,353,27,18),mono,0xa79f9f);
    recoveryLabel(root,resume ? @"Finish the container using the completed movie."
                              : @"Restart from the beginning with saved settings.",
                  NSMakeRect(205,323,370,18),mono,0xc6c8c0);
    recoveryLabel(root,@"Defer keeps the job for next launch. Cancel removes it.",
                  NSMakeRect(205,294,370,18),[NSFont systemFontOfSize:11],0xc6c8c0);
    for (int i=0; i<2; i++) {
        NSString *path = i ? output : source;
        CGFloat y = 228 - 92*i;
        recoveryLabel(root,i ? @"OUTPUT" : @"SOURCE",NSMakeRect(25,y,550,16),
            [NSFont monospacedSystemFontOfSize:10 weight:NSFontWeightMedium],0xffa100);
        recoveryLabel(root,path.lastPathComponent,NSMakeRect(25,y-23,550,20),
            [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold],0xf4f3ed);
        recoveryLabel(root,path.stringByDeletingLastPathComponent,NSMakeRect(25,y-48,550,18),mono,0xc6c8c0);
    }
    NSArray *titles = @[action, @"Save As..", @"Defer", @"Cancel"];
    for (int i=0; i<4; i++) {
        NSButton *button = [NSButton buttonWithTitle:titles[i] target:panel action:@selector(choose:)];
        button.tag = i;
        button.frame = NSMakeRect(i ? 25+(3-i)*143.67 : 456,15,i ? 135.67 : 119,32);
        button.bordered = NO;
        button.wantsLayer = YES;
        button.layer.cornerRadius = 7;
        button.layer.borderWidth = i ? 1 : 0;
        button.layer.borderColor = recoveryColor(0x656565).CGColor;
        button.layer.backgroundColor = recoveryColor(i ? 0 : 0x0059ff).CGColor;
        button.font = i ? mono : [NSFont systemFontOfSize:11.5 weight:NSFontWeightMedium];
        button.contentTintColor = recoveryColor(i ? 0xaaaaaa : 0xf4f3ed);
        if (!i) button.keyEquivalent = @"\r";
        if (i == 2) button.keyEquivalent = @"\033";
        [root addSubview:button];
    }
    [panel center];
    int choice = (int)[NSApp runModalForWindow:panel];
    [panel orderOut:nil];
    return choice;
}

char *ab_locate_encode_source(const char *missing) {
    NSOpenPanel *panel = [NSOpenPanel openPanel];
    panel.message = [NSString stringWithFormat:@"Locate the source for %@", [NSString stringWithUTF8String:missing]];
    panel.prompt = @"Use source";
    if ([panel runModal] != NSModalResponseOK) return NULL;
    return strdup(panel.URL.fileSystemRepresentation);
}
