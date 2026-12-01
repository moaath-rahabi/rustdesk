import 'dart:convert';
import 'dart:typed_data';

import 'package:file_picker/file_picker.dart';
import 'package:flex_color_picker/flex_color_picker.dart';
import 'package:flutter/material.dart';
import 'package:flutter_hbb/common.dart';
import 'package:flutter_hbb/models/platform_model.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge.dart' show FfiException;

const _settingsKey = 'privacy-appearance-settings';
const _imageKey = 'privacy-appearance-image';
const _logoKey = 'privacy-appearance-logo';
const _discardKey = 'privacy-appearance-discard';
const _applyAsAdminKey = 'privacy-appearance-apply-as-admin';

class PrivacyScreenAppearance extends StatefulWidget {
  const PrivacyScreenAppearance({super.key, required this.enabled});

  final bool enabled;

  @override
  State<PrivacyScreenAppearance> createState() =>
      _PrivacyScreenAppearanceState();
}

class _PrivacyScreenAppearanceState extends State<PrivacyScreenAppearance> {
  final _title = TextEditingController();
  Map<String, dynamic>? _appearance;
  Uint8List? _wallpaper;
  Uint8List? _logo;
  bool _hasImage = false;
  bool _hasLogo = false;
  bool _removeImage = false;
  bool _removeLogo = false;
  bool _busy = false;
  String? _applyAccess;
  String? _message;

  bool get _canEdit => widget.enabled && !_busy;

  @override
  void initState() {
    super.initState();
    _run(() async {
      await bind.mainSetOption(key: _discardKey, value: '');
      await _read();
    });
  }

  @override
  void dispose() {
    _title.dispose();
    super.dispose();
  }

  Future<void> _read() async {
    final data = jsonDecode(await bind.mainGetOption(key: _settingsKey))
        as Map<String, dynamic>;
    if (!mounted) return;
    final appearance = data['appearance'] as Map<String, dynamic>;
    _title.text = appearance['title'] as String;
    setState(() {
      _appearance = appearance;
      _applyAccess = data['apply_access'] as String;
      _hasImage = data['has_image'] as bool;
      _hasLogo = data['has_logo'] as bool;
      _wallpaper = null;
      _logo = null;
      _removeImage = false;
      _removeLogo = false;
    });
  }

  Future<void> _run(
    Future<void> Function() operation, {
    String failure = 'Failed',
  }) async {
    setState(() {
      _busy = true;
      _message = null;
    });
    try {
      await operation();
    } catch (error) {
      if (mounted) {
        final canceled = error is FfiException &&
            error.message == 'Windows administrator approval was canceled';
        setState(() => _message = translate(canceled
            ? 'Windows administrator approval was canceled'
            : failure));
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _choose(bool logo) async {
    await _run(() async {
      final result = await FilePicker.platform.pickFiles(
        type: FileType.custom,
        allowedExtensions: const ['png', 'jpg', 'jpeg', 'bmp', 'webp'],
      );
      final path = result?.files.single.path;
      if (!mounted || path == null) return;
      final key = logo ? _logoKey : _imageKey;
      await bind.mainSetOption(key: key, value: path);
      final bytes = base64Decode(await bind.mainGetOption(key: key));
      if (!mounted) return;
      setState(() {
        if (logo) {
          _logo = bytes;
          _removeLogo = false;
        } else {
          _wallpaper = bytes;
          _removeImage = false;
          _appearance!['mode'] = 4;
        }
      });
    }, failure: 'Could not import the privacy image');
  }

  Future<void> _apply({bool reset = false}) async {
    await _run(() async {
      final appearance =
          reset ? <String, dynamic>{} : {..._appearance!, 'title': _title.text};
      await bind.mainSetOption(
        key: _applyAccess == 'administrator' ? _applyAsAdminKey : _settingsKey,
        value: jsonEncode({
          'appearance': appearance,
          'remove_image': reset || _removeImage,
          'remove_logo': reset || _removeLogo,
        }),
      );
      if (!mounted) return;
      await _read();
      if (mounted) {
        setState(() => _message = translate('Privacy appearance saved'));
      }
    }, failure: 'Could not save the privacy appearance');
  }

  Widget _choice(String label, String key, List<String> names) {
    return Row(children: [
      Expanded(child: Text(translate(label))),
      DropdownButton<int>(
        value: _appearance![key] as int,
        items: [
          for (int index = 0; index < names.length; index++)
            DropdownMenuItem(
                value: index, child: Text(translate(names[index]))),
        ],
        onChanged: _canEdit
            ? (value) => setState(() => _appearance![key] = value)
            : null,
      ),
    ]);
  }

  Widget _color(String label, String key) {
    final color = Color(0xff000000 | (_appearance![key] as int));
    return Row(children: [
      Expanded(child: Text(translate(label))),
      TextButton(
        onPressed: _canEdit
            ? () async {
                final selected = await showColorPickerDialog(context, color);
                if (mounted) {
                  setState(() => _appearance![key] = selected.value & 0xffffff);
                }
              }
            : null,
        child: Container(
          width: 32,
          height: 20,
          decoration: BoxDecoration(
            color: color,
            border: Border.all(color: Theme.of(context).dividerColor),
          ),
        ),
      ),
    ]);
  }

  Widget _slider(String label, String key, int min, int max) {
    final value = _appearance![key] as int;
    return Row(children: [
      Expanded(child: Text(translate(label))),
      Expanded(
        child: Slider(
          min: min.toDouble(),
          max: max.toDouble(),
          divisions: max - min,
          value: value.toDouble(),
          label: '$value',
          onChanged: _canEdit
              ? (value) => setState(() => _appearance![key] = value.round())
              : null,
        ),
      ),
      SizedBox(width: 32, child: Text('$value')),
    ]);
  }

  Widget _toggle(String label, String key) {
    return CheckboxListTile(
      contentPadding: EdgeInsets.zero,
      title: Text(translate(label)),
      value: _appearance![key] as bool,
      onChanged: _canEdit
          ? (value) => setState(() => _appearance![key] = value)
          : null,
    );
  }

  @override
  Widget build(BuildContext context) {
    final appearance = _appearance;
    if (appearance == null) {
      return Padding(
        padding: const EdgeInsets.all(16),
        child: _busy
            ? const LinearProgressIndicator()
            : Text(_message ?? translate('Failed')),
      );
    }
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          _choice('Privacy background', 'mode', const [
            'Original RustDesk background',
            'Solid black',
            'Dark background with lock icon',
            'Custom color',
            'Custom image',
          ]),
          _toggle('Use compact emergency exit instructions', 'compact_exit'),
          if (appearance['mode'] != 0) ...[
            _color('Background color', 'background'),
            if (appearance['mode'] == 4) ...[
              Wrap(spacing: 8, children: [
                OutlinedButton(
                  onPressed: _canEdit ? () => _choose(false) : null,
                  child: Text(translate('Choose image')),
                ),
                TextButton(
                  onPressed: _canEdit &&
                          (_hasImage || _wallpaper != null) &&
                          !_removeImage
                      ? () => setState(() {
                            _wallpaper = null;
                            _removeImage = true;
                            appearance['mode'] = 0;
                          })
                      : null,
                  child: Text(translate('Remove custom image')),
                ),
              ]),
              if (_wallpaper != null)
                Image.memory(_wallpaper!, height: 120, fit: BoxFit.contain),
              _choice('Image scaling', 'layout', const [
                'Fill',
                'Fit',
                'Stretch',
                'Center',
              ]),
              CheckboxListTile(
                contentPadding: EdgeInsets.zero,
                title: Text(translate('Maintain aspect ratio')),
                value: appearance['layout'] != 2,
                onChanged: _canEdit
                    ? (value) => setState(() {
                          appearance['layout'] = value == true ? 1 : 2;
                        })
                    : null,
              ),
            ],
            _slider('Dark overlay (%)', 'tint', 0, 80),
            _toggle('Show privacy status text', 'show_status_text'),
            if (appearance['show_status_text'] == true) ...[
              TextField(
                enabled: _canEdit,
                controller: _title,
                maxLength: 160,
                decoration: InputDecoration(
                    labelText: translate('Privacy status text')),
              ),
              _color('Text color', 'text_color'),
              _slider('Font size', 'text_size', 12, 96),
              _choice(
                  'Text alignment', 'align', const ['Left', 'Center', 'Right']),
              _choice('Text position', 'position',
                  const ['Top', 'Center', 'Bottom']),
            ],
            _toggle('Show lock icon', 'lock_icon'),
            _toggle('Show decorative elements', 'decorations'),
            Wrap(spacing: 8, children: [
              OutlinedButton(
                onPressed: _canEdit ? () => _choose(true) : null,
                child: Text(translate('Choose organization logo')),
              ),
              TextButton(
                onPressed:
                    _canEdit && (_hasLogo || _logo != null) && !_removeLogo
                        ? () => setState(() {
                              _logo = null;
                              _removeLogo = true;
                            })
                        : null,
                child: Text(translate('Remove organization logo')),
              ),
            ]),
            if (_logo != null)
              Image.memory(_logo!, height: 54, fit: BoxFit.contain),
          ],
          if (_busy) const LinearProgressIndicator(),
          if (_message != null) Text(_message!),
          if (_applyAccess == 'unavailable')
            Text(translate(
                'Open the installed RustDesk as a Windows administrator to apply a privacy appearance')),
          Wrap(spacing: 8, children: [
            FilledButton(
              onPressed: _canEdit && _applyAccess != 'unavailable'
                  ? () => _apply()
                  : null,
              child: Text(translate(_applyAccess == 'administrator'
                  ? 'Apply as administrator'
                  : 'Apply')),
            ),
            TextButton(
              onPressed: _canEdit && _applyAccess != 'unavailable'
                  ? () => _apply(reset: true)
                  : null,
              child: Text(translate('Reset to default')),
            ),
          ]),
        ],
      ),
    );
  }
}
