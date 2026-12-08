/// Forkbase for Dart and Flutter.
///
/// - `Forkbase(url, key)`: agents' runs (each a world of its own; propose; review), jobs, evals, vectors and the
///   gateway and memory. The key is the service key (servers only), an agent's `fba_` token, or the anon key (chat).
/// - `fb.chat`: threads with a declared agent, as the signed-in person (the `accessToken` you pass, from
///   supabase_flutter's session) or for one (`ChatCaller.userId`, with the service key).
///
/// Tables, auth, storage and realtime speak Supabase's APIs: use supabase_flutter (or supabase) for them, pointed
/// at the same URL.
library;

import 'dart:async';
import 'dart:convert';

import 'package:http/http.dart' as http;

part 'src/errors.dart';
part 'src/agents.dart';
part 'src/jobs.dart';
part 'src/chat.dart';
part 'src/evals.dart';
part 'src/vectors.dart';
part 'src/gateway.dart';
part 'src/memory.dart';

/// Gives the signed-in person's access token (or null when nobody is signed in).
typedef AccessTokenProvider = FutureOr<String?> Function();

/// A client for a Forkbase server's own APIs.
///
/// ```dart
/// final fb = Forkbase('https://api.myapp.com', serviceKey);
/// final (:result, :outcome) = await fb.agents.withRun('close stale carts', (run) async {
///   return run.sql("update carts set closed = true where updated_at < now() - interval '30 days'");
/// });
/// ```
class Forkbase {
  /// The server, without a trailing slash.
  final String url;

  /// The service key, an agent's `fba_` token, or the anon key.
  final String key;

  final AccessTokenProvider? _accessToken;
  final Map<String, String> _headers;
  final http.Client _http;

  late final Agents agents = Agents._(this);
  late final Jobs jobs = Jobs._(this);
  late final Chat chat = Chat._(this);
  late final Evals evals = Evals._(this);
  late final Vectors vectors = Vectors._(this);
  late final Gateway gateway = Gateway._(this);
  late final Memory memory = Memory._(this);
  late final Accounts accounts = Accounts._(this);

  /// [accessToken] is asked for on each chat call made as the signed-in person, for example
  /// `() => Supabase.instance.client.auth.currentSession?.accessToken`. [httpClient] defaults to a new
  /// `http.Client`; pass your own (or a `MockClient` in tests).
  Forkbase(String url, this.key, {AccessTokenProvider? accessToken, Map<String, String>? headers, http.Client? httpClient})
      : url = url.replaceAll(RegExp(r'/+$'), ''),
        _accessToken = accessToken,
        _headers = {...?headers},
        _http = httpClient ?? http.Client() {
    if (this.url.isEmpty) throw ArgumentError('Forkbase: the server\'s URL');
    if (key.isEmpty) throw ArgumentError('Forkbase: a key (service_role, an agent\'s fba_ token, or anon for chat)');
  }

  /// Any route, with the client's key: `await fb.request('GET', '/platform/v1/project')`.
  Future<dynamic> request(String method, String path, [Object? body]) => _call(method, path, body: body);

  /// Closes the HTTP client (only when this client made it, or you are done with yours).
  void close() => _http.close();

  // ---- internals -------------------------------------------------------------------------------------------

  http.Request _request(String method, String path, Object? body, _Auth auth, {String? accept}) {
    final r = http.Request(method, Uri.parse(url + path));
    r.headers.addAll(_headers);
    r.headers['authorization'] = 'Bearer ${auth.bearer}';
    if (auth.apikey != null) r.headers['apikey'] = auth.apikey!;
    if (accept != null) r.headers['accept'] = accept;
    if (body != null) {
      r.headers['content-type'] = 'application/json';
      r.body = jsonEncode(body);
    }
    return r;
  }

  /// Sends a call: the status and the body (JSON, the text when it isn't JSON, null when empty).
  Future<(int, dynamic)> _raw(String method, String path, {Object? body, _Auth? auth, Duration? timeout}) async {
    final req = _request(method, path, body, auth ?? _Auth.token(key));
    Future<http.Response> send() async => http.Response.fromStream(await _http.send(req));
    final res = await send().timeout(timeout ?? const Duration(seconds: 120));
    return (res.statusCode, _parse(utf8.decode(res.bodyBytes)));
  }

  /// Sends a call and answers its body; a non-2xx answer throws [ForkbaseException].
  Future<dynamic> _call(String method, String path, {Object? body, _Auth? auth, Duration? timeout}) async {
    final (status, v) = await _raw(method, path, body: body, auth: auth, timeout: timeout);
    if (status < 200 || status >= 300) throw ForkbaseException._from(method, path, status, v);
    return v;
  }

  Future<Map<String, dynamic>> _map(String method, String path, {Object? body, _Auth? auth, Duration? timeout}) async {
    final v = await _call(method, path, body: body, auth: auth, timeout: timeout);
    if (v is Map<String, dynamic>) return v;
    throw ForkbaseException(0, 'bad_response', '$method $path: the answer isn\'t a JSON object', v);
  }

  /// Opens a server-sent event stream; a non-2xx answer throws [ForkbaseException] with its body.
  Stream<_SseEvent> _events(String method, String path, {Object? body, required _Auth auth}) async* {
    final req = _request(method, path, body, auth, accept: 'text/event-stream');
    final res = await _http.send(req);
    final lines = res.stream.transform(utf8.decoder).transform(const LineSplitter());
    if (res.statusCode < 200 || res.statusCode >= 300) {
      final text = await lines.join('\n');
      throw ForkbaseException._from(method, path, res.statusCode, _parse(text));
    }
    var name = 'message';
    final data = StringBuffer();
    _SseEvent? flush() {
      _SseEvent? e;
      if (data.isNotEmpty) {
        final text = data.toString();
        e = _SseEvent(name, _parse(text) ?? text);
      }
      name = 'message';
      data.clear();
      return e;
    }

    await for (final line in lines) {
      if (line.isEmpty) {
        final e = flush();
        if (e != null) yield e;
      } else if (line.startsWith(':')) {
        continue; // a comment (keep-alive)
      } else if (line.startsWith('event:')) {
        name = line.substring(6).trim();
      } else if (line.startsWith('data:')) {
        var v = line.substring(5);
        if (v.startsWith(' ')) v = v.substring(1);
        if (data.isNotEmpty) data.write('\n');
        data.write(v);
      }
    }
    final e = flush();
    if (e != null) yield e;
  }
}

/// Who a call is made as: a bearer token, and the `apikey` header (none for Forkbase's own `fb..` tokens).
class _Auth {
  final String bearer;
  final String? apikey;
  const _Auth(this.bearer, this.apikey);
  factory _Auth.token(String t) => _Auth(t, t.startsWith('fb') ? null : t);
}

class _SseEvent {
  final String name;
  final dynamic data;
  const _SseEvent(this.name, this.data);
}

dynamic _parse(String text) {
  if (text.trim().isEmpty) return null;
  try {
    return jsonDecode(text);
  } on FormatException {
    return text;
  }
}

String _enc(String s) => Uri.encodeComponent(s);

/// `?a=1&b=2` from the pairs that have a value ('' when none do).
String _query(Map<String, Object?> pairs) {
  final parts = [
    for (final e in pairs.entries)
      if (e.value != null) '${e.key}=${_enc(e.value.toString())}'
  ];
  return parts.isEmpty ? '' : '?${parts.join('&')}';
}

/// A JSON object from the pairs that have a value.
Map<String, Object?> _object(Map<String, Object?> pairs) => {
      for (final e in pairs.entries)
        if (e.value != null) e.key: e.value
    };

// typed reads of a JSON map, failing with a bad_response error
T _req<T>(Map<String, dynamic> j, String k) {
  final v = j[k];
  if (v is T) return v;
  throw ForkbaseException(0, 'bad_response', 'the server\'s answer has no $k (${T.toString()})', j);
}

T? _opt<T>(Map<String, dynamic> j, String k) {
  final v = j[k];
  return v is T ? v : null;
}

int? _int(Map<String, dynamic> j, String k) {
  final v = j[k];
  return v is num ? v.toInt() : null;
}

double? _double(Map<String, dynamic> j, String k) {
  final v = j[k];
  return v is num ? v.toDouble() : null;
}

List<Map<String, dynamic>> _list(dynamic v, String k) {
  final l = v is Map ? v[k] : null;
  if (l is! List) throw ForkbaseException(0, 'bad_response', 'the server\'s answer has no list $k', v);
  return l.whereType<Map<String, dynamic>>().toList();
}
