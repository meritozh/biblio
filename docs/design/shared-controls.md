# Shared controls

Biblio's shared controls are tools on the same sheet of paper. Every floating control is the popup surface the menus and popovers already use: `sheet`, a `keyline` edge, and the popup shadow. Inside it, space and `rule` do the grouping. The controls take their shapes from Biblio v0.10.0 and their look from `DESIGN.md`. The paginated picker, filter editor, metadata form, floating dialog with its restore tab, progress panel stack, confirm dialog, and empty and loading states read as siblings of today's menus, not as imported widgets.

## Who and where

A person organizing a library in the macOS desktop window, 1200 by 800 points by default. The controls appear in the library toolbar, the import review, file editing, and the management pages.

## The one thing each control is for

- **Picker:** the list. A press on a row selects or clears it.
- **Filter editor:** the condition rows. Apply is the main action, Cancel the safe one.
- **Metadata form:** the fields. The dialog that hosts the form owns Save, so the form has no submit of its own.
- **Floating dialog:** its content. Minimize and Close are icon buttons in the header, and the footer holds the work's own actions.
- **Progress panel:** the file rows. Clear completed is a small ghost button.
- **Confirm dialog:** the sentence that names the object and the consequence. The action is Danger, and Cancel holds focus when the dialog opens.

## What follows v0.10.0, and what does not

The shapes follow v0.10.0: a popover picker, a row-by-row condition editor, panels stacked at the bottom-right, and an in-app confirm. The look does not. The brass accent, the 12-point radii, and the card shadows stay out. Radii stay at 6 and 4, hairlines separate, and only floating surfaces cast a shadow. A control that broke from `DESIGN.md` would look like a second app inside this one.

The confirm dialog is in-app rather than the native alert. On macOS, the native alert gives Return to no button when the action is destructive. The in-app dialog can put focus on Cancel, so Return cancels, the way v0.10.0 did.

Transfer progress leaves the status bar and returns to the progress panel stack. Each file has a row with its own state, and the status bar keeps the latest job result.

## Type, colour and motion

Dialog titles are 17-point Georgia. Panel titles are 14-point sans, semibold. Body text is 14 points and captions 12. A selected row or chip uses `tint` with an `accent` check. `danger` marks only the Danger button, failed rows, and failure counts. A tag swatch is 10 points at `radius_sm`. Icons come from `ui::icon` at 16 points. There is no illustration.

Popups enter as they do today: they rise 4 points and fade in, `slow`. A minimized floating dialog fades out `fast`, and its restore tab fades in at the bottom-right, `base`. A new progress panel rises into the stack, `base`. A row's state changes only its glyph and colour, and an active row's glyph spins. With reduced motion, every change is instant.

## States

- **Picker:** first load, empty, no match, loading more, and creating.
- **Filter editor:** no conditions, an incomplete row (it filters nothing), and edited (Apply is enabled).
- **Progress panel:** queued, running with its phase and a progress bar, done, failed, and skipped. Minimized, it shows only its done and total counts.
- **Confirm dialog:** idle, and busy, when the action reads "Deleting…" and both buttons are disabled.
- **Empty state:** an optional action. **Loading state:** a caption.
