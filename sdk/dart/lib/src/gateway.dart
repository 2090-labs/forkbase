part of '../forkbase.dart';

/// `/gateway/v1` (service key): the connections Forkbase keeps keys for, and the actions runs send after a merge.
class Gateway {
  final Forkbase _c;
  Gateway._(this._c);

  /// Every connection with what uses it (never its secret).
  Future<List<dynamic>> connections() async => (await _c._map('GET', '/gateway/v1/connections'))['connections'] as List? ?? const [];

  Future<dynamic> connection(String name) => _c._call('GET', '/gateway/v1/connections/${_enc(name)}');

  /// Makes a connection: `{'name', 'kind', ...}` (see the Gateway docs). Its secret is sealed on the server.
  Future<dynamic> createConnection(Map<String, Object?> connection) => _c._call('POST', '/gateway/v1/connections', body: connection);

  Future<dynamic> updateConnection(String name, Map<String, Object?> patch) =>
      _c._call('PATCH', '/gateway/v1/connections/${_enc(name)}', body: patch);

  /// Deletes a connection; [force] even while something uses it.
  Future<void> deleteConnection(String name, {bool force = false}) async =>
      await _c._call('DELETE', '/gateway/v1/connections/${_enc(name)}${_query({'force': force ? 'true' : null})}');

  /// One cheap call through the connection: `{ok, detail}`.
  Future<dynamic> testConnection(String name) => _c._call('POST', '/gateway/v1/connections/${_enc(name)}/test');

  /// Actions, newest first; [status]: `pending`, `running`, `done`, `failed`, `dismissed`, `cancelled`.
  Future<List<dynamic>> actions({String? status, String? run, int? limit}) async =>
      (await _c._map('GET', '/gateway/v1/actions${_query({'status': status, 'run': run, 'limit': limit})}'))['actions'] as List? ?? const [];

  /// Sends a failed action again, its tries started over.
  Future<dynamic> retryAction(String id) => _c._call('POST', '/gateway/v1/actions/${_enc(id)}/retry');

  /// Sets a failed action aside.
  Future<dynamic> dismissAction(String id) => _c._call('POST', '/gateway/v1/actions/${_enc(id)}/dismiss');
}
