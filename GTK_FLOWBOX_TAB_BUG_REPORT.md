# GTK FlowBox Tab Navigation Focus Chain Exit Bug

## Summary
GTK's `GtkFlowBox` widget does not properly exit the focus chain when pressing Tab to navigate forward/backward. Focus becomes stuck on the last focusable child of the FlowBox and cannot proceed to the next widget in the tab chain.

## Expected Behavior
When a user presses Tab while focus is on a focusable child of a FlowBox:
- If there are more children in the FlowBox in that direction: focus moves to the next child
- If there are no more children: focus should move to the next focusable widget after the FlowBox in the tab chain

## Actual Behavior
When pressing Tab on the last focusable child of a FlowBox, focus remains stuck on that child and does not move to the next widget in the tab chain.

## Root Cause
In `gtk/gtkflowbox.c`, the `gtk_flow_box_focus()` function (lines ~1200-1260) handles focus navigation within FlowBox children. When there are no more focusable children in the requested direction (`next_focus_child == NULL`), the code does this:

```c
if (next_focus_child == NULL)
  {
    if (direction == GTK_DIR_UP || direction == GTK_DIR_DOWN ||
        direction == GTK_DIR_LEFT || direction == GTK_DIR_RIGHT)
      {
        if (gtk_widget_keynav_failed (GTK_WIDGET (box), direction))
          return TRUE;
      }
    return FALSE;
  }
```

**The bug:** Tab navigation uses `GTK_DIR_TAB_FORWARD` and `GTK_DIR_TAB_BACKWARD`, which are NOT included in the conditional check. This means `gtk_widget_keynav_failed()` is never called for Tab keys, so focus cannot escape the FlowBox.

## Steps to Reproduce
1. Create a GTK4 application with a vertical container holding:
   - Some initial focusable widget (e.g., Button)
   - A FlowBox with focusable children (e.g., CheckButtons)
   - Another focusable widget after the FlowBox (e.g., Button)

2. Set focus to the first Button
3. Press Tab multiple times to reach the last CheckButton in the FlowBox
4. Press Tab again
5. **Expected:** Focus moves to the Button after the FlowBox
6. **Actual:** Focus remains stuck on the last CheckButton in the FlowBox

## Affected GTK Versions
- GTK4 (confirmed in 4.0+, likely all versions)

## Workaround
Applications using FlowBox must implement custom keyboard navigation handling or avoid using FlowBox for focusable children elements that need proper tab chain participation.

## Suggested Fix
In `gtk_flow_box_focus()`, the direction check should include Tab directions:

```c
if (next_focus_child == NULL)
  {
    if (direction == GTK_DIR_UP || direction == GTK_DIR_DOWN ||
        direction == GTK_DIR_LEFT || direction == GTK_DIR_RIGHT ||
        direction == GTK_DIR_TAB_FORWARD || direction == GTK_DIR_TAB_BACKWARD)  // ADD THIS LINE
      {
        if (gtk_widget_keynav_failed (GTK_WIDGET (box), direction))
          return TRUE;
      }
    return FALSE;
  }
```

This would allow `gtk_widget_keynav_failed()` to be called for Tab navigation, properly signaling that the widget cannot handle the navigation and allowing the focus to pass to the next widget in the chain.
