# Known Issues

## GTK4 FlowBox Tab Navigation Bug (Issue #29)

### Description
Tab keyboard navigation does not properly exit GTK's `GtkFlowBox` when cycling through focusable children. When focus reaches the last focusable child in a FlowBox (or when pressing Tab on any child when there are no more children in that direction), pressing Tab again does not move focus to the next widget in the application's focus chain. Focus becomes stuck on the FlowBox child.

### Impact
- In EasyTZ: Tab navigation gets stuck when exiting from squad selection pills (FlowBox with CheckButton children)
- Also affects the metrics tiles in the "Selected meeting" block (another FlowBox with non-focusable tiles)
- Users must use mouse to click to escape these focus-trapped areas

### Root Cause
This is a bug in GTK4's `gtk_flow_box_focus()` function in `gtk/gtkflowbox.c`. The function only signals focus chain exit (`keynav_failed`) for arrow key navigation directions (UP, DOWN, LEFT, RIGHT) but NOT for Tab directions (TAB_FORWARD, TAB_BACKWARD). This prevents the focus from properly escaping the FlowBox to the next widget.

**GTK Source Code (gtkflowbox.c, lines ~1200-1260):**
```c
if (next_focus_child == NULL)
  {
    if (direction == GTK_DIR_UP || direction == GTK_DIR_DOWN ||
        direction == GTK_DIR_LEFT || direction == GTK_DIR_RIGHT)
      {
        if (gtk_widget_keynav_failed (GTK_WIDGET (box), direction))
          return TRUE;
      }
    return FALSE;  // BUG: Tab directions never reach keynav_failed()
  }
```

### Status
- **Not Fixed:** This is a GTK library bug, not an application code defect
- **Reported:** Bug report filed to GNOME GTK project (pending)
- **Workaround:** None implemented in EasyTZ; users are advised to use mouse navigation as a workaround

### Related Files
- Affected UI components: Squad selection pills (`ubuntu/src/views.rs`, line ~245-250)
- Affected UI components: Meeting metrics tiles (`ubuntu/src/views.rs`, line ~1030-1065)
- Bug report: `GTK_FLOWBOX_TAB_BUG_REPORT.md`

### Suggested GTK Fix
Add `GTK_DIR_TAB_FORWARD` and `GTK_DIR_TAB_BACKWARD` to the direction check:

```c
if (next_focus_child == NULL)
  {
    if (direction == GTK_DIR_UP || direction == GTK_DIR_DOWN ||
        direction == GTK_DIR_LEFT || direction == GTK_DIR_RIGHT ||
        direction == GTK_DIR_TAB_FORWARD || direction == GTK_DIR_TAB_BACKWARD)  // FIX
      {
        if (gtk_widget_keynav_failed (GTK_WIDGET (box), direction))
          return TRUE;
      }
    return FALSE;
  }
```
