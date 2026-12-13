import 'dart:convert';
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';

typedef _FreeStrNative = Void Function(Pointer<Utf8>);
typedef _FreeStrDart = void Function(Pointer<Utf8>);
typedef _Call0 = Pointer<Utf8> Function();
typedef _Call1 = Pointer<Utf8> Function(Pointer<Utf8>);
typedef _Call2 = Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>);
typedef _Call3 =
    Pointer<Utf8> Function(Pointer<Utf8>, Pointer<Utf8>, Pointer<Utf8>);
typedef _Call4 =
    Pointer<Utf8> Function(
      Pointer<Utf8>,
      Pointer<Utf8>,
      Pointer<Utf8>,
      Pointer<Utf8>,
    );

/// Save checkpointJson before retrying a failed sync or GC.
class PlumoSyncError implements Exception {
  PlumoSyncError(
    this.message,
    this.checkpointJson,
    this.massDelete,
    this.vaultMismatch,
  );
  final String message;
  final String checkpointJson;
  final bool massDelete;
  final bool vaultMismatch;

  @override
  String toString() => message;
}

/// Flutter / Dart FFI bridge to `libplumo_ffi.so` (Android) / `plumo_ffi` (iOS).
class PlumoCoreFfi {
  PlumoCoreFfi._(this._lib) {
    _free = _lib.lookupFunction<_FreeStrNative, _FreeStrDart>(
      'plumo_free_string',
    );
    _version = _lib.lookupFunction<_Call0, _Call0>('plumo_core_version');
    if (version()['apiVersion'] != 2) {
      throw StateError('Rebuild plumo-ffi with API version 2');
    }
  }

  final DynamicLibrary _lib;
  late final _FreeStrDart _free;
  late final _Call0 _version;

  factory PlumoCoreFfi.open() {
    final lib = Platform.isAndroid
        ? DynamicLibrary.open('libplumo_ffi.so')
        : Platform.isIOS
        ? DynamicLibrary.process()
        : DynamicLibrary.open(
            Platform.isWindows ? 'plumo_ffi.dll' : 'libplumo_ffi.so',
          );
    return PlumoCoreFfi._(lib);
  }

  dynamic _consume(Pointer<Utf8> ptr) {
    if (ptr == nullptr) throw StateError('Null FFI response');
    try {
      final map = jsonDecode(ptr.toDartString()) as Map<String, dynamic>;
      if (map['ok'] == true) return map['data'];
      final message = map['error'] as String? ?? 'PlumoCore FFI error';
      final saved = map['checkpointJson'];
      if (saved is String) {
        throw PlumoSyncError(
          message,
          saved,
          map['massDelete'] == true,
          map['vaultMismatch'] == true,
        );
      }
      throw Exception(message);
    } finally {
      _free(ptr);
    }
  }

  // All arguments use the same native type. Keep allocations alive for one call.
  T _call<T>(String symbol, List<String?> args) => using((arena) {
    final p = args.map<Pointer<Utf8>>((s) {
      if (s == null) return nullptr;
      if (s.contains('\x00')) throw ArgumentError('NUL in C string');
      return s.toNativeUtf8(allocator: arena);
    }).toList();
    switch (p.length) {
      case 1:
        return _consume(_lib.lookupFunction<_Call1, _Call1>(symbol)(p[0])) as T;
      case 2:
        return _consume(_lib.lookupFunction<_Call2, _Call2>(symbol)(p[0], p[1]))
            as T;
      case 3:
        return _consume(
              _lib.lookupFunction<_Call3, _Call3>(symbol)(p[0], p[1], p[2]),
            )
            as T;
      case 4:
        return _consume(
              _lib.lookupFunction<_Call4, _Call4>(symbol)(
                p[0],
                p[1],
                p[2],
                p[3],
              ),
            )
            as T;
      default:
        throw ArgumentError('Unexpected argument count');
    }
  });

  Map<String, dynamic> version() =>
      Map<String, dynamic>.from(_consume(_version()));

  Map<String, dynamic> listVault(String root, {String? localKeyB64}) =>
      _call('plumo_vault_list', [root, localKeyB64]);

  String readNote(String path, {String? localKeyB64}) =>
      _call('plumo_note_read', [path, localKeyB64]);

  void writeNote(String path, String text, {String? localKeyB64}) {
    _call<bool>('plumo_note_write', [path, text, localKeyB64]);
  }

  String createNote(String vaultRoot, {String? dirRel}) =>
      _call('plumo_note_create', [vaultRoot, dirRel]);

  List<dynamic> search(String vaultRoot, String query, {String? localKeyB64}) =>
      _call('plumo_vault_search', [vaultRoot, query, localKeyB64]);

  String generateDevice(String id) =>
      jsonEncode(_call<Map<String, dynamic>>('plumo_device_generate', [id]));

  Map<String, dynamic> testBackend(String backendJson) =>
      _call('plumo_sync_test', [backendJson]);

  Map<String, dynamic> initE2EE(
    String backendJson,
    String deviceJson,
    String name,
  ) => _call('plumo_sync_init_e2ee_v2', [backendJson, deviceJson, name]);

  Map<String, dynamic> initPlaintext(String deviceJson) =>
      _call('plumo_sync_init_plaintext_v2', [deviceJson]);

  Map<String, dynamic> unlockRecovery(
    String backendJson,
    String deviceJson,
    String name,
    String recoveryKey,
  ) => _call('plumo_sync_unlock_recovery_v2', [
    backendJson,
    deviceJson,
    name,
    recoveryKey,
  ]);

  Map<String, dynamic> unlockPassphrase(
    String backendJson,
    String deviceJson,
    String name,
    String passphrase,
  ) => _call('plumo_sync_unlock_passphrase_v2', [
    backendJson,
    deviceJson,
    name,
    passphrase,
  ]);

  void setPassphrase(
    String backendJson,
    String checkpointJson,
    String passphrase,
  ) {
    _call<bool>('plumo_sync_set_passphrase_v2', [
      backendJson,
      checkpointJson,
      passphrase,
    ]);
  }

  Map<String, dynamic> syncRun({
    required String vaultRoot,
    required String backendJson,
    required String checkpointJson,
    String? localKeyB64,
    bool allowMassDelete = false,
    bool rebind = false,
  }) {
    final options = jsonEncode({
      if (localKeyB64 != null) 'localKeyB64': localKeyB64,
      'allowMassDelete': allowMassDelete,
      'rebind': rebind,
    });
    return _call('plumo_sync_run_v2', [
      vaultRoot,
      backendJson,
      checkpointJson,
      options,
    ]);
  }

  List<dynamic> devices(String backendJson, String checkpointJson) =>
      _call('plumo_sync_devices_v2', [backendJson, checkpointJson]);

  Map<String, dynamic> revokeDevice(
    String backendJson,
    String checkpointJson,
    String targetId,
  ) => _call('plumo_sync_revoke_device_v2', [
    backendJson,
    checkpointJson,
    targetId,
  ]);

  Map<String, dynamic> regenerateRecovery(
    String backendJson,
    String checkpointJson,
  ) =>
      _call('plumo_sync_regenerate_recovery_v2', [backendJson, checkpointJson]);

  Map<String, dynamic> gc(String backendJson, String checkpointJson) =>
      _call('plumo_sync_gc_v2', [backendJson, checkpointJson]);

  Map<String, dynamic> startPairing(
    String backendJson,
    String checkpointJson,
  ) => _call('plumo_pair_host_start_v2', [backendJson, checkpointJson]);

  Map<String, dynamic> pollHost(String sessionId) =>
      _call('plumo_pair_host_poll_v2', [sessionId]);

  void approvePairing(String sessionId, String checkpointJson) {
    _call<bool>('plumo_pair_host_approve_v2', [sessionId, checkpointJson]);
  }

  void cancelPairing(String sessionId) {
    _call<bool>('plumo_pair_host_cancel_v2', [sessionId]);
  }

  Map<String, dynamic> joinPairing(
    String backendJson,
    String codeOrUri,
    String deviceJson,
    String name,
  ) => _call('plumo_pair_join_v2', [backendJson, codeOrUri, deviceJson, name]);

  Map<String, dynamic> pollGuest(String backendJson, String guestJson) =>
      _call('plumo_pair_guest_poll_v2', [backendJson, guestJson]);
}
