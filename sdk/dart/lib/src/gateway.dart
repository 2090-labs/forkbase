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

/// People's linked accounts (Google, Microsoft, GitHub, Slack) through the gateway's OAuth connections. Each call
/// takes the client's service key ([userId] names the person) or, with [token], a person's access token for their
/// own accounts.
class Accounts {
  final Forkbase _c;
  Accounts._(this._c);

  _Auth? _as(String? token) => token == null ? null : _Auth(token, _c.key);

  /// Starts linking: `{url}` to send the person's browser to; the provider sends it back to [redirectTo].
  Future<dynamic> link(String provider, {String? userId, List<String>? scopes, String? redirectTo, String? token}) =>
      _c._call('POST', '/gateway/v1/accounts/link',
          body: {
            'provider': provider,
            if (userId != null) 'user_id': userId,
            if (scopes != null) 'scopes': scopes,
            if (redirectTo != null) 'redirect_to': redirectTo,
          },
          auth: _as(token));

  Future<List<dynamic>> list({String? userId, String? provider, String? token}) async =>
      (await _c._map('GET', '/gateway/v1/accounts${_query({'user_id': userId, 'provider': provider})}', auth: _as(token)))['accounts'] as List? ??
      const [];

  Future<dynamic> get(String id, {String? token}) => _c._call('GET', '/gateway/v1/accounts/${_enc(id)}', auth: _as(token));

  /// Revokes the provider's token where it can, and forgets the account.
  Future<dynamic> unlink(String id, {String? token}) => _c._call('DELETE', '/gateway/v1/accounts/${_enc(id)}', auth: _as(token));

  /// One cheap call with the account: `{ok, account, detail}`.
  Future<dynamic> test(String id, {String? token}) => _c._call('POST', '/gateway/v1/accounts/${_enc(id)}/test', auth: _as(token));

  /// A read with the run's person's account: [path] on [provider], or a typed read ([action]
  /// `google.calendar.list_events` with [args]). The body comes back marked `untrusted`.
  Future<dynamic> request(String run,
          {String? provider, String? path, String? action, Map<String, Object?>? args, String? account, String? token}) =>
      _c._call('POST', '/gateway/v1/accounts/request',
          body: {
            'run': run,
            if (provider != null) 'provider': provider,
            if (path != null) 'path': path,
            if (action != null) 'action': action,
            if (args != null) 'args': args,
            if (account != null) 'account': account,
          },
          auth: _as(token));
}
