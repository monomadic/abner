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
typedef void (*AbViewCallback)(int mode);
typedef void (*AbMenuCallback)(int action);
static AbViewCallback ab_view_cb = NULL;
static AbMenuCallback ab_menu_cb = NULL;
@interface AbMenuTarget : NSObject
- (void)selectMode:(NSMenuItem *)sender;
- (void)menuAction:(NSMenuItem *)sender;
@end
@implementation AbMenuTarget
- (void)selectMode:(NSMenuItem *)sender {
    if (ab_view_cb != NULL) ab_view_cb((int)sender.tag);
}
- (void)menuAction:(NSMenuItem *)sender {
    if (ab_menu_cb != NULL) ab_menu_cb((int)sender.tag);
}
@end

// Menu action tags — mirrored by open.rs's MenuAction.
enum { AB_MENU_OPEN = 1, AB_MENU_REVEAL = 2, AB_MENU_EXPORT = 3, AB_MENU_CLOSE = 4, AB_MENU_COPY_FRAME = 5, AB_MENU_COPY_PATHNAME = 6,
       AB_MENU_MASK_IMPORT = 7, AB_MENU_MASK_EXPORT = 8, AB_MENU_MASK_CLEAR = 9, AB_MENU_MASK_AUTODETECT = 10,
       AB_MENU_COPY_FILE = 11, AB_MENU_UNDO = 12, AB_MENU_REDO = 13 };

static NSMenuItem *ab_item(NSMenu *menu, NSString *title, SEL action, NSString *key,
                           NSEventModifierFlags mods, NSInteger tag, id target) {
    NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title action:action keyEquivalent:key];
    item.keyEquivalentModifierMask = mods;
    item.target = target;
    item.tag = tag;
    [menu addItem:item];
    return item;
}

@interface AbPresetTarget : NSObject
@property(nonatomic) NSInteger selection;
- (void)choosePreset:(NSMenuItem *)sender;
@end

@implementation AbPresetTarget
- (void)choosePreset:(NSMenuItem *)sender {
    self.selection = sender.tag;
}
@end

// The field's lower-left corner is supplied in logical points from the top
// of the content view, the same coordinate space as the painted selector.
NSInteger ab_choose_preset(const char *const *names, size_t count, size_t selected,
                           double x, double y, double width) {
    NSView *view = NSApp.keyWindow.contentView;
    if (view == nil) return -1;
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"Presets"];
    menu.minimumWidth = width;
    AbPresetTarget *target = [AbPresetTarget new];
    target.selection = -1;
    for (size_t i = 0; i < count; i++) {
        NSString *name = [NSString stringWithUTF8String:names[i]];
        NSMenuItem *item = ab_item(menu, name, @selector(choosePreset:), @"", 0, i, target);
        item.state = i == selected ? NSControlStateValueOn : NSControlStateValueOff;
    }
    NSPoint anchor = NSMakePoint(x, view.isFlipped ? y : NSMaxY(view.bounds) - y);
    [menu popUpMenuPositioningItem:nil atLocation:anchor inView:view];
    return target.selection;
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
void ab_sync_menus(int mode, bool has_clips, bool can_export, bool can_undo, bool can_redo, int mask, AbViewCallback view_cb, AbMenuCallback menu_cb) {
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
        mask_heading = mask_menu.supermenu == bar ? [bar itemAtIndex:[bar indexOfItemWithSubmenu:mask_menu]] : nil;
    }
    for (NSMenuItem *item in file.itemArray) {
        switch (item.tag) {
            case AB_MENU_OPEN: item.enabled = YES; break;
            case AB_MENU_EXPORT: item.enabled = can_export; break;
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

// `from_os`: 2 for the initial launch document, 1 for a later Finder open,
// 0 for the in-app picker (adds sources).
typedef void (*AbOpenCallback)(const char *path, int from_os);

static AbOpenCallback ab_open_cb = NULL;
static BOOL ab_finished_launching = NO;

static void ab_application_open_urls(id self, SEL _cmd, NSApplication *application,
                                     NSArray<NSURL *> *urls) {
    (void)self;
    (void)_cmd;
    (void)application;
    for (NSURL *url in urls) {
        if (![url isFileURL]) {
            continue;
        }
        const char *path = url.fileSystemRepresentation;
        if (path != NULL && ab_open_cb != NULL) {
            ab_open_cb(path, ab_finished_launching ? 1 : 2);
        }
    }
}

// Main thread only, after winit's EventLoop::new (which creates the app and
// installs its delegate) and before the run loop starts. Returns 1 when the
// handler is grafted, 0 when there was no delegate to graft onto, 2 when
// the delegate already implements the selector (a future winit grew its
// own — our callback will never fire; the Rust side logs it).
int ab_install_open_handler(AbOpenCallback cb) {
    ab_open_cb = cb;
    [[NSNotificationCenter defaultCenter] addObserverForName:NSApplicationDidFinishLaunchingNotification
        object:NSApp queue:nil usingBlock:^(NSNotification *note) {
            (void)note;
            ab_finished_launching = YES;
        }];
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
void ab_choose_files(void) {
    static NSOpenPanel *panel = nil;
    if (panel != nil) { [panel makeKeyAndOrderFront:nil]; return; }
    panel = [NSOpenPanel openPanel];
    panel.canChooseFiles = YES;
    panel.canChooseDirectories = NO;
    panel.allowsMultipleSelection = YES;
    panel.prompt = @"Add sources";
    [panel beginWithCompletionHandler:^(NSModalResponse response) {
        if (response == NSModalResponseOK) {
            for (NSURL *url in panel.URLs) {
                if (url.isFileURL && ab_open_cb != NULL) ab_open_cb(url.fileSystemRepresentation, 0);
            }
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

int ab_recover_encode(const char *detail, bool resume) {
    NSAlert *alert = [[NSAlert alloc] init];
    alert.messageText = resume ? @"Resume interrupted encode?" : @"Restart interrupted encode?";
    alert.informativeText = [NSString stringWithUTF8String:detail];
    [alert addButtonWithTitle:resume ? @"Resume" : @"Restart"];
    [alert addButtonWithTitle:@"Choose output…"];
    [alert addButtonWithTitle:@"Later"];
    [alert addButtonWithTitle:@"Discard job"];
    return (int)([alert runModal] - NSAlertFirstButtonReturn);
}

char *ab_locate_encode_source(const char *missing) {
    NSOpenPanel *panel = [NSOpenPanel openPanel];
    panel.message = [NSString stringWithFormat:@"Locate the source for %@", [NSString stringWithUTF8String:missing]];
    panel.prompt = @"Use source";
    if ([panel runModal] != NSModalResponseOK) return NULL;
    return strdup(panel.URL.fileSystemRepresentation);
}
