part of '../forkbase.dart';

/// Whom or what a memory is about: at least one key. A search, list or profile sees the memories whose scope holds
/// every key it gives.
class MemoryScope {
  /// The person it is about.
  final String? userId;

  /// A conversation or session.
  final String? thread;
  final String? agent;
  final String? app;

  const MemoryScope({this.userId, this.thread, this.agent, this.app});

  MemoryScope.fromJson(Map<String, dynamic> j)
      : userId = _opt(j, 'user_id'),
        thread = _opt(j, 'thread'),
        agent = _opt(j, 'agent'),
        app = _opt(j, 'app');

  Map<String, Object?> toJson() => _object({'user_id': userId, 'thread': thread, 'agent': agent, 'app': app});
}

/// A memory: one fact.
class MemoryItem {
  final String id;
  final String content;
  final MemoryScope scope;
  final String? kind;
  final String? source;
  final List<String> tags;
  final List<String> entities;
  final double importance;

  /// `active` or `forgotten`.
  final String status;

  /// Why it was forgotten.
  final String? reason;
  final int createdAt;
  final int updatedAt;

  /// In search results: the fused score and what made it (`text_rank`, `vector_rank`, `similarity`, `recency`,
  /// `importance`, `entities_matched`; `staged` for a run's own memory).
  final double? score;
  final Map<String, dynamic>? signals;

  MemoryItem.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        content = _opt(j, 'content') ?? '',
        scope = MemoryScope.fromJson(_opt<Map<String, dynamic>>(j, 'scope') ?? const {}),
        kind = _opt(j, 'kind'),
        source = _opt(j, 'source'),
        tags = _strings(j['tags']),
        entities = _strings(j['entities']),
        importance = _double(j, 'importance') ?? 0.5,
        status = _opt(j, 'status') ?? 'active',
        reason = _opt(j, 'reason'),
        createdAt = _int(j, 'created_at') ?? 0,
        updatedAt = _int(j, 'updated_at') ?? 0,
        score = _double(j, 'score'),
        signals = _opt(j, 'signals');
}

/// What [Memory.add] did.
class MemoryAdded {
  final bool written;
  final MemoryItem? memory;
  final int? version;

  /// The nearest memories of the same scope: `{id, content, score, similarity}`.
  final List<Map<String, dynamic>> near;

  /// `add`, `update:<id>` (a near memory says much the same: change that one) or `duplicate:<id>`.
  final String suggestion;

  /// In a run: the change waits for the run to merge.
  final bool staged;

  MemoryAdded.fromJson(Map<String, dynamic> j)
      : written = j['written'] == true,
        memory = j['memory'] is Map<String, dynamic> ? MemoryItem.fromJson(j['memory'] as Map<String, dynamic>) : null,
        version = _int(j, 'version'),
        near = (j['near'] as List? ?? const []).whereType<Map<String, dynamic>>().toList(),
        suggestion = _opt(j, 'suggestion') ?? 'add',
        staged = j['staged'] == true;
}

/// One version in a memory's history.
class MemoryVersion {
  final int version;

  /// `added`, `updated`, `forgotten`, `restored` or `deleted`.
  final String op;
  final MemoryItem? memory;

  /// The run whose merge made it, if any.
  final String? run;
  final String? actor;
  final int at;

  MemoryVersion.fromJson(Map<String, dynamic> j)
      : version = _int(j, 'version') ?? 0,
        op = _req(j, 'op'),
        memory = j['memory'] is Map<String, dynamic> ? MemoryItem.fromJson(j['memory'] as Map<String, dynamic>) : null,
        run = _opt(j, 'run'),
        actor = _opt(j, 'actor'),
        at = _int(j, 'at') ?? 0;
}

/// `/memory/v1`: facts an agent learns about people and work, found again later, corrected and forgotten, each
/// change a version. `fb.memory` acts with the client's key (service key: everything; an agent's `fba_` token:
/// reads); `run.memory` acts as the run, whose adds, changes and forgets are staged until the run merges.
class Memory {
  final Forkbase _c;
  final Run? _run;
  Memory._(this._c, [this._run]);

  _Auth? get _auth {
    final run = _run;
    if (run == null) return null;
    final t = run.token;
    if (t == null) throw StateError('run.memory: this run has no token (a run from agents.run has one)');
    return _Auth.token(t);
  }

  Future<Map<String, dynamic>> _do(String method, String path, [Object? body]) => _c._map(method, '/memory/v1$path', body: body, auth: _auth);

  Map<String, Object?> _scope(MemoryScope s) => s.toJson();

  /// Remembers one fact. [dedup]: `add` (default), `skip` (only if no near memory says the same) or `check`
  /// (write nothing, only say what it would do).
  Future<MemoryAdded> add(String content, MemoryScope scope,
          {String? kind, String? source, List<String>? tags, List<String>? entities, double? importance, List<double>? embedding, String? dedup}) async =>
      MemoryAdded.fromJson(await _do(
          'POST',
          '/memories',
          _object({
            'content': content,
            'scope': _scope(scope),
            'kind': kind,
            'source': source,
            'tags': tags,
            'entities': entities,
            'importance': importance,
            'embedding': embedding,
            'dedup': dedup,
          })));

  /// The best memories for [query] (words) and/or [embedding] in a scope, best first, each with a score and signals.
  /// [since], [until] and [asOf] are milliseconds since 1970.
  Future<List<MemoryItem>> search(MemoryScope scope,
      {String? query,
      List<double>? embedding,
      int? k,
      List<String>? tags,
      List<String>? entities,
      String? kind,
      int? since,
      int? until,
      double? minImportance,
      bool includeForgotten = false,
      int? asOf}) async {
    final v = await _do(
        'POST',
        '/search',
        _object({
          'query': query,
          'embedding': embedding,
          'scope': _scope(scope),
          'k': k,
          'tags': tags,
          'entities': entities,
          'kind': kind,
          'since': since,
          'until': until,
          'min_importance': minImportance,
          'include_forgotten': includeForgotten ? true : null,
          'as_of': asOf,
        }));
    return [for (final m in _list(v, 'memories')) MemoryItem.fromJson(m)];
  }

  /// A scope's active memories, most important first.
  Future<List<MemoryItem>> profile(MemoryScope scope, {String? kind, int? limit, int? asOf}) async {
    final v = await _do('GET', '/profile${_query({..._scope(scope), 'kind': kind, 'limit': limit, 'as_of': asOf})}');
    return [for (final m in _list(v, 'memories')) MemoryItem.fromJson(m)];
  }

  /// A scope's memories, newest first; pass [next] as [before] for the next page.
  Future<({List<MemoryItem> memories, int? next})> list(
      {MemoryScope scope = const MemoryScope(), String? kind, int? limit, int? before, bool includeForgotten = false, int? asOf}) async {
    final q = {..._scope(scope), 'kind': kind, 'limit': limit, 'before': before, 'include_forgotten': includeForgotten ? 'true' : null, 'as_of': asOf};
    final v = await _do('GET', '/memories${_query(q)}');
    return (memories: [for (final m in _list(v, 'memories')) MemoryItem.fromJson(m)], next: _int(v, 'next'));
  }

  /// One memory (as it was at [asOf], when given).
  Future<MemoryItem> get(String id, {int? asOf}) async => MemoryItem.fromJson(await _do('GET', '/memories/${_enc(id)}${_query({'as_of': asOf})}'));

  /// Changes a memory's fields (its scope stays). Answers the memory as it is now (as the run sees it, in a run).
  Future<MemoryItem?> update(String id,
      {String? content, List<double>? embedding, List<String>? tags, List<String>? entities, double? importance, String? kind, String? source}) async {
    final v = await _do(
        'PATCH',
        '/memories/${_enc(id)}',
        _object({
          'content': content,
          'embedding': embedding,
          'tags': tags,
          'entities': entities,
          'importance': importance,
          'kind': kind,
          'source': source,
        }));
    return v['memory'] is Map<String, dynamic> ? MemoryItem.fromJson(v['memory'] as Map<String, dynamic>) : null;
  }

  /// Hides a memory from searches, lists and profiles (kept in history, restorable); [hard] deletes it.
  Future<Map<String, dynamic>> forget(String id, {String? reason, bool hard = false}) =>
      _do('POST', '/memories/${_enc(id)}/forget', _object({'reason': reason, 'hard': hard ? true : null}));

  /// Brings back [version]'s content and fields; with no version, makes a forgotten memory active again.
  Future<MemoryItem?> restore(String id, {int? version}) async {
    final v = await _do('POST', '/memories/${_enc(id)}/restore', _object({'version': version}));
    return v['memory'] is Map<String, dynamic> ? MemoryItem.fromJson(v['memory'] as Map<String, dynamic>) : null;
  }

  /// Every version, newest first (service key).
  Future<List<MemoryVersion>> history(String id, {int? limit}) async =>
      [for (final x in _list(await _do('GET', '/memories/${_enc(id)}/history${_query({'limit': limit})}'), 'versions')) MemoryVersion.fromJson(x)];

  /// Asks [model] (`connection/model`) for the durable facts in [messages] (`{role, content}`) and adds each: one
  /// answer a fact, `{content, written, suggestion, memory}`.
  Future<List<Map<String, dynamic>>> extract(List<Map<String, String>> messages, MemoryScope scope, String model, {String? dedup}) async =>
      _list(await _do('POST', '/extract', _object({'messages': messages, 'scope': _scope(scope), 'model': model, 'dedup': dedup})), 'facts');

  /// Erases everything remembered about a person, history included (service key).
  Future<Map<String, dynamic>> eraseUser(String userId) => _do('DELETE', '/users/${_enc(userId)}');

  /// The embedding model: `{model, dimension}`.
  Future<Map<String, dynamic>> settings() => _do('GET', '/settings');

  /// Sets the embedding model (`connection/model`, or null for words only) and optionally its [dimension].
  Future<Map<String, dynamic>> setSettings(String? model, {int? dimension}) => _do('PUT', '/settings', {'model': model, if (dimension != null) 'dimension': dimension});
}

List<String> _strings(dynamic v) => v is List ? [for (final x in v) x.toString()] : const [];
