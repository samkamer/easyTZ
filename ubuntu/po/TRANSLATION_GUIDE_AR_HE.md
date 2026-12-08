# Translation Guide: Arabic and Hebrew for EasyTZ

This guide is for professional translators and community contributors translating EasyTZ into Arabic (`ar.po`) and Hebrew (`he.po`).

## Overview

EasyTZ is a meeting time-zone planner for distributed teams. It ranks meeting windows by working-hour fairness across time zones and shows impact by squad and named attendees.

**Key features to understand:**
- **Squads:** Teams or departments (e.g., "Engineering", "Design")
- **Working/Stretch/Off-Hours:** Classification of meeting fit in each person's local time
- **DST (Daylight Saving Time):** Automatic time transitions (e.g., spring-forward, fall-back)
- **IANA Time Zones:** Standard time-zone identifiers (e.g., "Asia/Dubai", "Europe/Tel_Aviv")
- **Participant Selection:** Users select which team members to include in the meeting analysis

## Important Terms (Do Not Translate)

These terms must remain **unchanged** in all languages:

- **IANA time-zone identifiers:** `Asia/Dubai`, `Europe/Tel_Aviv`, `Africa/Cairo`, `UTC`, etc.
- **Measurement units in specific contexts:** `px` (pixels), `°C` (Celsius, if displayed), `UTC offset` (e.g., `+02:00`)
- **Placeholder syntax:** `{name}`, `{count}`, `{error}`, `%s`, `%d` — these must remain exactly as shown
- **Product name:** "EasyTZ" (can be translated as "مزامنة المناطق الزمنية السهلة" for description, but product name stays "EasyTZ")

## Terminology Reference

| English | Arabic | Hebrew | Context |
|---------|--------|--------|---------|
| Squad | الفريق/الفرقة | צוות | A group of people (team/department) |
| Participant/Teammate | المشارك/زميل | משתתף/חברו | Individual person in the roster |
| Roster | قائمة الفريق | רשימה | List of all team members |
| Working hours | ساعات العمل | שעות עבודה | Standard work schedule |
| Stretch hours | ساعات مرنة | שעות גמישות | Extended/flexible hours |
| Off-Hours | خارج ساعات العمل | שעות פנאי | Outside work and stretch hours |
| Meeting window | نافذة الاجتماع | חלון הפגישה | Proposed meeting time slot |
| Time zone | المنطقة الزمنية | אזור זמן | Geographic time reference |
| DST/Transition | الانتقال الموسمي | המעבר לשעון קיץ | Daylight Saving Time change |
| Ranked | مصنف | דורג | Ordered by fairness score |
| Score | الدرجة | ניקוד | Fairness percentage (0–100%) |

## Placeholder Preservation (Critical)

Every `{placeholder}` and format specifier must be preserved exactly:

**Example 1 — Single placeholder:**
- English: `"Found {count} team members"`
- Arabic: `"وجدت {count} من أعضاء الفريق"` (placeholder stays `{count}`)
- Hebrew: `"מצאתי {count} חברי צוות"` (placeholder stays `{count}`)

**Example 2 — Multiple placeholders:**
- English: `"Meeting for {name} in {zone} at {time}"`
- Arabic: `"اجتماع {name} في {zone} في {time}"` (all placeholders preserved)
- Hebrew: `"פגישה ל-{name} ב{zone} בשעה {time}"` (all placeholders preserved)

**Example 3 — Printf-style format (less common, but preserve exactly):**
- English: `"Score: %d%%"`
- Arabic: `"الدرجة: %d%%"` (printf specifier `%d` and `%%` unchanged)
- Hebrew: `"ניקוד: %d%%"` (printf specifier and literal `%` both preserved)

## Pluralization Rules

### Arabic

Traditional Arabic uses 6 plural forms, but EasyTZ simplifies to 2 for consistency:
- **Form 0:** singular (n = 0 or 1) — used for "no items" or "1 item"
- **Form 1:** plural (n ≥ 2) — used for "2 or more items"

Header in `ar.po`:
```
Plural-Forms: nplurals=2; plural=n > 1;
```

**Example:**
- English singular: `"One teammate"`
- English plural: `"{count} teammates"`
- Arabic Form 0 (1 person): `"زميل واحد"`
- Arabic Form 1 (2+ people): `"{count} زملاء"`

### Hebrew

Hebrew plural rule:
- **Form 0:** singular (n = 1)
- **Form 1:** plural (n ≠ 1, includes 0)

Header in `he.po`:
```
Plural-Forms: nplurals=2; plural=n != 1;
```

**Example:**
- English singular: `"One teammate"`
- English plural: `"{count} teammates"`
- Hebrew Form 0 (1 person): `"חברו אחד"`
- Hebrew Form 1 (0 or 2+ people): `"{count} חברים"`

## Common Phrases & UI Context

| English | Arabic | Hebrew | UI Location |
|---------|--------|--------|-------------|
| **Core Actions** | | | |
| "Open Roster" | "فتح قائمة الفريق" | "פתח רשימה" | Button in planner |
| "Quick meeting" | "اجتماع سريع" | "פגישה מהירה" | Menu/button |
| "Quick view" | "عرض سريع" | "תצוגה מהירה" | Tray/menu |
| "Settings" | "الإعدادات" | "הגדרות" | Menu |
| **Date/Time** | | | |
| "Meeting date" | "تاريخ الاجتماع" | "תאריך הפגישה" | Label |
| "Start time" | "وقت البدء" | "זמן התחלה" | Label |
| "Duration" | "المدة" | "משך" | Label |
| "30/60/90 minutes" | "30/60/90 دقيقة" | "30/60/90 דקות" | Option |
| **Analysis Results** | | | |
| "Top 5 windows" | "أفضل 5 نوافذ" | "5 החלונות המובילים" | Section header |
| "Working" | "ساعات العمل" | "שעות עבודה" | Category/badge |
| "Stretch" | "ساعات مرنة" | "שעות גמישות" | Category/badge |
| "Off-Hours" | "خارج ساعات العمل" | "שעות פנאי" | Category/badge |
| "Score" | "الدرجة" | "ניקוד" | Column header |
| **Navigation** | | | |
| "Previous" | "السابق" | "הקודם" | Button tooltip |
| "Next" | "التالي" | "הבא" | Button tooltip |
| "Select all" | "تحديد الكل" | "בחר הכל" | Button |
| "Clear" | "مسح" | "נקה" | Button |

## UI Layout Considerations

### Arabic

- **Text direction:** Right-to-left (RTL)
- **Buttons:** Mirror to the right
- **Arrows:** Reverse direction (← becomes →, → becomes ←)
- **Lists:** Flow right-to-left
- **Icons:** Some may need horizontal flipping (e.g., arrow buttons)
- **Number formatting:** Use Arabic-Indic numerals (٠١٢٣...) OR ASCII numerals (0123...) — confirm with maintainer

### Hebrew

- **Text direction:** Right-to-left (RTL)
- **Buttons:** Mirror to the right
- **Arrows:** Reverse direction
- **Lists:** Flow right-to-left
- **Icons:** Some may need horizontal flipping
- **Number formatting:** Use ASCII numerals (0123...) by default

## Testing Your Translation

### 1. **Validate Syntax**
```bash
cd <easytz-repo>
python3 ubuntu/po/i18n.py validate
```

Ensure your `.po` file passes without errors.

### 2. **Check Completeness**
```bash
grep 'msgstr ""' ubuntu/po/ar.po | wc -l
```

Count empty translations. Aim for 0 (all filled) before submission.

### 3. **Test with Pseudo-Locale (Expansion Check)**
```bash
python3 ubuntu/po/i18n.py pseudo --only 'Open Roster'
```

Verify placeholders are preserved in generated pseudo-locale output.

### 4. **Interactive GTK Test (if you have the build environment)**
```bash
LC_ALL=en_US.UTF-8 LANGUAGE=ar cargo run -p easytz
# or for Hebrew:
LC_ALL=en_US.UTF-8 LANGUAGE=he cargo run -p easytz
```

Walk through the UI:
- Check for truncation/wrapping in compact mode (360px)
- Verify RTL layout is correct (buttons mirrored, text flows right-to-left)
- Test keyboard navigation
- Verify screen-reader announcements (if screen reader available)

## Common Mistakes to Avoid

1. **❌ Translating placeholders:** Don't change `{count}` to `{عدد}` — keep it as `{count}`
2. **❌ Changing format specifiers:** `%s`, `%d`, `%%` must stay exact
3. **❌ Omitting punctuation:** If English has `:`, your translation should too
4. **❌ Changing capitalization rules:** Follow your language's capitalization norms, but mirror English structure
5. **❌ Over-explaining:** Keep translations concise; verbose text may truncate in compact UI
6. **❌ Forgetting plural forms:** Always fill BOTH singular and plural forms
7. **❌ Using informal register in formal UI:** Maintain professional tone (similar to French/German translations)

## File Format

The `.po` file is a text format. Each entry looks like:

```
#: ubuntu/src/actions.rs:33
msgid "Meeting summary copied to the clipboard"
msgstr "ترجمتك هنا"
```

- `#:` = location in source code (don't edit)
- `msgid` = English source (don't edit)
- `msgstr` = your translation (edit this)

**For plurals:**
```
#: ubuntu/src/roster_view.rs:456
msgid "{count} teammate"
msgid_plural "{count} teammates"
msgstr[0] "{count} زميل"      # Singular form (Arabic Form 0)
msgstr[1] "{count} زملاء"     # Plural form (Arabic Form 1)
```

## Submitting Your Translation

1. **Complete the `.po` file** (all empty `msgstr` filled)
2. **Run validation:** `python3 ubuntu/po/i18n.py validate`
3. **Test interactively** if possible (GTK test, RTL check)
4. **Create a pull request** with your translation
5. **Include notes:**
   - Native language of translator(s)
   - Any terminology decisions or context
   - Known limitations or areas needing review

## References

- **IANA Time Zone Database:** https://www.iana.org/time-zones
- **GNU gettext Manual:** https://www.gnu.org/software/gettext/manual/
- **PO File Format:** https://www.gnu.org/software/gettext/manual/gettext.html#PO-Files
- **Arabic Localization Guide:** (Add link if exists)
- **Hebrew Localization Guide:** (Add link if exists)

## Questions or Issues?

Contact the maintainer or open an issue on GitHub: https://github.com/samkamer/easyTZ/issues

---

**Last Updated:** Dec 8, 2026  
**EasyTZ Version:** 1.2.0  
**Languages:** Arabic (`ar`), Hebrew (`he`)
