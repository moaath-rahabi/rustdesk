import 'dart:async';

import 'package:flutter_hbb/common.dart' show SessionID;
import 'package:flutter_hbb/common/shared_state.dart';
import 'package:flutter_hbb/generated_bridge.dart';
import 'package:flutter_hbb/models/model.dart';
import 'package:flutter_hbb/models/platform_model.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:uuid/uuid.dart';

class _PrivacyBinding extends Fake implements RustdeskImpl {
  bool active = true;
  var implementation = Completer<String?>();

  @override
  bool sessionGetToggleOptionSync(
          {required SessionID sessionId, required String arg, dynamic hint}) =>
      active;

  @override
  Future<String?> sessionGetOption(
          {required SessionID sessionId, required String arg, dynamic hint}) =>
      implementation.future;
}

class _Session extends Fake implements FFI {
  @override
  final SessionID sessionId = const Uuid().v4obj();
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('an older activation cannot recheck privacy mode after host exit',
      () async {
    final session = _Session();
    final model = FfiModel(WeakReference(session));
    final sessionId = session.sessionId;
    const peerId = 'test-peer';
    const modeOne = 'privacy_mode_impl_exclude_from_capture';
    final binding = _PrivacyBinding();
    platformFFI.setBindingForTesting(binding);
    PrivacyModeState.init(peerId);
    addTearDown(() {
      PrivacyModeState.delete(peerId);
      model.dispose();
    });
    PrivacyModeState.find(peerId).value = modeOne;

    final pending = model.updatePrivacyMode({}, sessionId, peerId);
    binding.active = false;
    await model.updatePrivacyMode({}, sessionId, peerId);
    expect(PrivacyModeState.find(peerId).value, isEmpty);

    binding.implementation.complete(modeOne);
    await pending;
    expect(PrivacyModeState.find(peerId).value, isEmpty);

    binding.active = true;
    await model.updatePrivacyMode({}, sessionId, peerId);
    expect(PrivacyModeState.find(peerId).value, modeOne);

    final olderImplementation = Completer<String?>();
    binding.implementation = olderImplementation;
    final olderActivation = model.updatePrivacyMode({}, sessionId, peerId);
    binding.implementation = Completer<String?>()..complete(modeOne);
    await model.updatePrivacyMode({}, sessionId, peerId);
    olderImplementation.complete('privacy_mode_impl_mag');
    await olderActivation;
    expect(PrivacyModeState.find(peerId).value, modeOne);
  });
}
