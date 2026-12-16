// Family Todo's look, shared with the web app (front/web/src/styles.css holds the same values):
// warm paper, dark ink, one green for what you can do, serif headings.
import 'package:material_ui/material_ui.dart';

class Palette {
  const Palette({
    required this.paper,
    required this.surface,
    required this.ink,
    required this.muted,
    required this.line,
    required this.accent,
    required this.onAccent,
    required this.accentSoft,
    required this.danger,
    required this.dangerSoft,
  });

  final Color paper,
      surface,
      ink,
      muted,
      line,
      accent,
      onAccent,
      accentSoft,
      danger,
      dangerSoft;

  static const light = Palette(
    paper: Color(0xFFFBF7F0),
    surface: Color(0xFFFFFFFF),
    ink: Color(0xFF1F2A2E),
    muted: Color(0xFF56646A),
    line: Color(0xFFE6DFD3),
    accent: Color(0xFF0F6B5C),
    onAccent: Color(0xFFFFFFFF),
    accentSoft: Color(0xFFDCEFE9),
    danger: Color(0xFFA3261E),
    dangerSoft: Color(0xFFFBE9E7),
  );

  static const dark = Palette(
    paper: Color(0xFF141A1C),
    surface: Color(0xFF1D2528),
    ink: Color(0xFFEDE9E1),
    muted: Color(0xFFA3B0B5),
    line: Color(0xFF2E393D),
    accent: Color(0xFF6FD0BC),
    onAccent: Color(0xFF0B2420),
    accentSoft: Color(0xFF1F3B36),
    danger: Color(0xFFFF9D94),
    dangerSoft: Color(0xFF3A211F),
  );

  static Palette of(BuildContext context) =>
      Theme.of(context).brightness == Brightness.dark ? dark : light;
}

const radius = 14.0;
const _serif = [
  'Iowan Old Style',
  'Palatino',
  'Georgia',
  'Noto Serif',
  'serif',
];

/// A heading in the serif face.
TextStyle titleStyle(BuildContext context, {double size = 30}) => TextStyle(
  fontFamily: _serif.first,
  fontFamilyFallback: _serif,
  fontSize: size,
  height: 1.2,
  fontWeight: FontWeight.w600,
  color: Palette.of(context).ink,
);

ThemeData theme(Brightness brightness) {
  final p = brightness == Brightness.dark ? Palette.dark : Palette.light;
  final field = OutlineInputBorder(
    borderRadius: BorderRadius.circular(10),
    borderSide: BorderSide(color: p.line),
  );
  return ThemeData(
    brightness: brightness,
    scaffoldBackgroundColor: p.paper,
    colorScheme:
        ColorScheme.fromSeed(
          seedColor: p.accent,
          brightness: brightness,
        ).copyWith(
          primary: p.accent,
          onPrimary: p.onAccent,
          surface: p.surface,
          onSurface: p.ink,
          error: p.danger,
          outline: p.line,
        ),
    appBarTheme: AppBarTheme(
      backgroundColor: p.surface,
      foregroundColor: p.ink,
      elevation: 0,
      scrolledUnderElevation: 0,
      shape: Border(bottom: BorderSide(color: p.line)),
    ),
    inputDecorationTheme: InputDecorationTheme(
      filled: true,
      fillColor: p.surface,
      border: field,
      enabledBorder: field,
      focusedBorder: field.copyWith(
        borderSide: BorderSide(color: p.accent, width: 2),
      ),
      contentPadding: const EdgeInsets.symmetric(horizontal: 12, vertical: 12),
    ),
    filledButtonTheme: FilledButtonThemeData(
      style: FilledButton.styleFrom(
        minimumSize: const Size(64, 48),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
        textStyle: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
      ),
    ),
    textButtonTheme: TextButtonThemeData(
      style: TextButton.styleFrom(
        foregroundColor: p.accent,
        minimumSize: const Size(48, 48),
        textStyle: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
      ),
    ),
    checkboxTheme: CheckboxThemeData(
      shape: const CircleBorder(),
      side: BorderSide(color: p.muted, width: 2),
    ),
  );
}

/// A white card with a hairline border.
class Sheet extends StatelessWidget {
  const Sheet({
    super.key,
    required this.child,
    this.padding = const EdgeInsets.all(14),
  });

  final Widget child;
  final EdgeInsets padding;

  @override
  Widget build(BuildContext context) {
    final p = Palette.of(context);
    return DecoratedBox(
      decoration: BoxDecoration(
        color: p.surface,
        border: Border.all(color: p.line),
        borderRadius: BorderRadius.circular(radius),
      ),
      child: Padding(padding: padding, child: child),
    );
  }
}

/// A count or a mark in a rounded pill; `quiet` for what needs no attention.
class Pill extends StatelessWidget {
  const Pill(this.text, {super.key, this.quiet = false, this.small = false});

  final String text;
  final bool quiet, small;

  @override
  Widget build(BuildContext context) {
    final p = Palette.of(context);
    return Container(
      padding: EdgeInsets.symmetric(
        horizontal: small ? 9 : 11,
        vertical: small ? 1 : 3,
      ),
      decoration: BoxDecoration(
        color: quiet ? null : p.accentSoft,
        border: Border.all(color: quiet ? p.line : p.accentSoft),
        borderRadius: BorderRadius.circular(999),
      ),
      child: Text(
        text,
        style: TextStyle(
          color: quiet ? p.muted : p.accent,
          fontWeight: FontWeight.w600,
          fontSize: small ? 13 : 14.5,
        ),
      ),
    );
  }
}

/// The provider's error message, announced to a screen reader when it appears.
class ErrorNotice extends StatelessWidget {
  const ErrorNotice(this.message, {super.key});

  final String message;

  @override
  Widget build(BuildContext context) {
    final p = Palette.of(context);
    return Semantics(
      liveRegion: true,
      child: Container(
        width: double.infinity,
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
        decoration: BoxDecoration(
          color: p.dangerSoft,
          borderRadius: BorderRadius.circular(10),
        ),
        child: Text(
          message,
          style: TextStyle(color: p.danger, fontWeight: FontWeight.w600),
        ),
      ),
    );
  }
}

/// A notice that is no error (an invitation accepted, a link that waits), announced likewise.
class InfoNotice extends StatelessWidget {
  const InfoNotice(this.message, {super.key, this.onDismiss});

  final String message;
  final VoidCallback? onDismiss;

  @override
  Widget build(BuildContext context) {
    final p = Palette.of(context);
    return Semantics(
      liveRegion: true,
      child: Container(
        width: double.infinity,
        padding: const EdgeInsets.fromLTRB(14, 6, 6, 6),
        decoration: BoxDecoration(
          color: p.accentSoft,
          borderRadius: BorderRadius.circular(10),
        ),
        child: Row(
          children: [
            Expanded(
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 5),
                child: Text(
                  message,
                  style: TextStyle(
                    color: p.accent,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
            ),
            if (onDismiss != null)
              TextButton(onPressed: onDismiss, child: const Text('Dismiss')),
          ],
        ),
      ),
    );
  }
}

/// The app's mark: a check in a rounded square.
class Mark extends StatelessWidget {
  const Mark({super.key, this.size = 24});

  final double size;

  @override
  Widget build(BuildContext context) {
    final p = Palette.of(context);
    return ExcludeSemantics(
      child: Container(
        width: size,
        height: size,
        decoration: BoxDecoration(
          color: p.accent,
          borderRadius: BorderRadius.circular(size * 0.3),
        ),
        child: Icon(Icons.check_rounded, color: p.onAccent, size: size * 0.8),
      ),
    );
  }
}
