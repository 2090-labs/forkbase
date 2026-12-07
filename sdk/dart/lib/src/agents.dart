part of '../forkbase.dart';

/// An agent as `create` answers it: its `fba_` [token] is shown this once.
class CreatedAgent {
  final String id;
  final String name;
  final String? policy;
  final String token;

  CreatedAgent.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        name = _req(j, 'name'),
        policy = _opt(j, 'policy'),
        token = _req(j, 'token');
}

/// An agent as `list` answers it.
class AgentInfo {
  final String id;
  final String name;
  final String? policy;
  final bool disabled;
  final int createdAt;

  AgentInfo.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        name = _req(j, 'name'),
        policy = _opt(j, 'policy'),
        disabled = _opt<bool>(j, 'disabled') ?? false,
        createdAt = _int(j, 'created_at') ?? 0;
}

/// A run as the server shows it.
class RunInfo {
  final String id;
  final String status;
  final String? agentId;
  final String? world;
  final String? policy;
  final String? intent;
  final dynamic meta;

  /// How it ended: merged rows, a held run's reasons, a failure.
  final dynamic outcome;
  final String? decidedBy;

  /// `live`, `dry`, `eval` or `replay`.
  final String? mode;

  /// What it queued for after the merge, or what was sent.
  final dynamic actions;

  /// Its model calls: `calls`, `input_tokens`, `output_tokens`, `cost_usd`, ...
  final dynamic usage;
  final int? createdAt;
  final int? updatedAt;
  final int? expiresAt;

  /// Only when the run starts: its `fbr_` token and a Postgres URL to its world.
  final String? token;
  final String? databaseUrl;

  /// The whole answer.
  final Map<String, dynamic> raw;

  RunInfo.fromJson(Map<String, dynamic> j, {String? status})
      : id = _req(j, 'id'),
        status = status ?? _req(j, 'status'),
        agentId = _opt(j, 'agent_id'),
        world = _opt(j, 'world'),
        policy = _opt(j, 'policy'),
        intent = _opt(j, 'intent'),
        meta = j['meta'],
        outcome = j['outcome'],
        decidedBy = _opt(j, 'decided_by'),
        mode = _opt(j, 'mode'),
        actions = j['actions'],
        usage = j['usage'],
        createdAt = _int(j, 'created_at'),
        updatedAt = _int(j, 'updated_at'),
        expiresAt = _int(j, 'expires_at'),
        token = _opt(j, 'token'),
        databaseUrl = _opt(j, 'database_url'),
        raw = j;
}

/// One statement's result.
class SqlStatement {
  final List<String> columns;

  /// Each row a list of values in [columns] order.
  final List<List<dynamic>> rows;
  final Map<String, dynamic> raw;

  SqlStatement._(this.columns, this.rows, this.raw);

  factory SqlStatement._parse(Map<String, dynamic> j) {
    final cols = [for (final c in (j['columns'] as List? ?? const [])) c.toString()];
    final rows = <List<dynamic>>[
      for (final r in (j['rows'] as List? ?? const []))
        if (r is List)
          r
        else if (r is Map)
          [for (final c in cols) r[c]]
        else
          [r]
    ];
    return SqlStatement._(cols, rows, j);
  }
}

/// What one SQL call in a run's world answered: a result per statement.
class SqlResult {
  final List<SqlStatement> statements;
  final dynamic raw;

  SqlResult._(this.statements, this.raw);

  factory SqlResult.fromJson(dynamic v) {
    if (v is Map<String, dynamic>) {
      final list = v['results'];
      if (list is List) return SqlResult._([for (final s in list.whereType<Map<String, dynamic>>()) SqlStatement._parse(s)], v);
      if (v.containsKey('columns') || v.containsKey('rows')) return SqlResult._([SqlStatement._parse(v)], v);
    }
    return SqlResult._(const [], v);
  }

  /// The last statement's columns.
  List<String> get columns => statements.isEmpty ? const [] : statements.last.columns;

  /// The last statement's rows.
  List<List<dynamic>> get rows => statements.isEmpty ? const [] : statements.last.rows;

  /// The last statement's rows as maps keyed by column.
  List<Map<String, dynamic>> get records => [
        for (final r in rows) {for (var i = 0; i < columns.length && i < r.length; i++) columns[i]: r[i]}
      ];
}

/// What `propose()` answered. It never throws for these three: read [status].
class ProposeOutcome {
  /// `merged`, `held` (a person reviews it) or `conflict` (the data changed under it; start a new run). A trial
  /// answers `discarded` with its verdict.
  final String status;

  /// The whole answer: `merged`, `reasons`, `version`, `conflicts`, a trial's `would` and `checks`.
  final Map<String, dynamic> raw;

  const ProposeOutcome(this.status, this.raw);

  bool get isMerged => status == 'merged';
  bool get isHeld => status == 'held';
  bool get isConflict => status == 'conflict';

  /// Why a policy held it, as the server words it.
  String? get reasons {
    final r = raw['reasons'];
    if (r is String) return r;
    if (r is List) return r.join('; ');
    return null;
  }

  /// A conflict's code: `conflict`, or `stale_reads` when rows the run read changed.
  String? get conflictCode => isConflict ? raw['code'] as String? : null;
}

/// A page of a run's ledger; [next] is the entry to page after, when there may be more.
class LedgerPage {
  final String run;
  final List<dynamic> entries;
  final String? next;

  LedgerPage.fromJson(Map<String, dynamic> j)
      : run = _req(j, 'run'),
        entries = _opt<List>(j, 'entries') ?? const [],
        next = _opt(j, 'next');
}

/// A webhook. Its [secret] (to check `forkbase-signature`) is shown when it is made.
class Webhook {
  final String id;
  final String url;
  final List<String> events;
  final String? secret;
  final int? createdAt;

  Webhook.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        url = _req(j, 'url'),
        events = [for (final e in (_opt<List>(j, 'events') ?? const [])) e.toString()],
        secret = _opt(j, 'secret'),
        createdAt = _int(j, 'created_at');
}

/// Something that happened to a run (`run.merged`, `run.held`, `effect.slack.post`, ...).
class AgentEvent {
  final String id;
  final String type;
  final String? run;
  final dynamic data;
  final int createdAt;

  AgentEvent.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        type = _req(j, 'type'),
        run = _opt(j, 'run'),
        data = j['data'],
        createdAt = _int(j, 'created_at') ?? 0;
}

/// A run: a world of its own where an agent reads and writes; nothing reaches the data until [propose].
class Run {
  final Forkbase _c;
  RunInfo _info;

  /// The run's `fbr_` token, when this client started it. Its calls use it.
  final String? token;

  /// A Postgres URL to the run's world, when this client started it: any Postgres driver works there.
  final String? databaseUrl;

  Run._(this._c, this._info)
      : token = _info.token,
        databaseUrl = _info.databaseUrl;

  String get id => _info.id;
  String get status => _info.status;

  /// The run as last read.
  RunInfo get info => _info;

  _Auth? get _auth => token == null ? null : _Auth.token(token!);

  /// Memory as this run: its adds, changes and forgets are staged and merge with it.
  late final Memory memory = Memory._(_c, this);
  String get _base => '/agents/v1/runs/${_enc(id)}';

  /// SQL in this run's world.
  Future<SqlResult> sql(String query, [List<Object?> params = const []]) async =>
      SqlResult.fromJson(await _c._call('POST', '$_base/sql', body: {'sql': query, 'params': params}, auth: _auth));

  /// The rows this run inserted, updated and deleted. [view]: `rows` (default), `summary` or `sql`.
  Future<dynamic> changes({String? view, int? limit}) =>
      _c._call('GET', '$_base/changes${_query({'view': view, 'limit': limit})}', auth: _auth);

  /// The run's steps, oldest first.
  Future<LedgerPage> ledger({String? after, int? limit}) async =>
      LedgerPage.fromJson(await _c._map('GET', '$_base/ledger${_query({'after': after, 'limit': limit})}', auth: _auth));

  /// What the run changed, kept when it was proposed (rows with before and after, effects, a trial's verdict).
  Future<dynamic> snapshot() => _c._call('GET', '$_base/snapshot', auth: _auth);

  /// Counts a model call the run made elsewhere in its spend and budget. Without [costUsd], the price table's.
  Future<dynamic> reportUsage(String model, {int inputTokens = 0, int outputTokens = 0, double? costUsd}) => _c._call('POST', '$_base/usage',
      body: _object({'model': model, 'input_tokens': inputTokens, 'output_tokens': outputTokens, 'cost_usd': costUsd}), auth: _auth);

  /// Asks to merge: `merged`, `held` or `conflict` (never thrown). Anything else, such as 403 when an `actAs`
  /// person may not make these changes, throws.
  Future<ProposeOutcome> propose() async {
    final path = '$_base/propose';
    final (status, v) = await _c._raw('POST', path, auth: _auth);
    final o = v is Map<String, dynamic> ? v : <String, dynamic>{};
    if (status == 409) {
      return ProposeOutcome('conflict', {...o, 'code': o['code'] ?? 'conflict', 'status': 'conflict'});
    }
    if (status < 200 || status >= 300) throw ForkbaseException._from('POST', path, status, v);
    final s = (o['status'] ?? 'unknown').toString();
    _info = RunInfo.fromJson(_info.raw, status: s);
    return ProposeOutcome(s, o);
  }

  /// Drops the world and everything in it.
  Future<dynamic> discard() => _c._call('POST', '$_base/discard', auth: _auth);

  /// Reads the run again (status, outcome, usage).
  Future<RunInfo> refresh() async => _info = RunInfo.fromJson(await _c._map('GET', _base, auth: _auth));
}

/// How a run starts.
class RunOptions {
  /// With the service key: whose run it is.
  final String? agent;
  final int? ttlSeconds;
  final Object? meta;

  /// A signed-in person's access token: the run's changes merge only if that person could make them under RLS.
  final String? actAs;

  /// With the service key: a merge policy for this run instead of the agent's.
  final String? policy;

  /// With the service key: the run reads and changes only rows whose `column` holds `value`.
  final ({String column, String value})? tenant;

  /// `dry` or `eval` for a trial that can't merge.
  final String? mode;

  /// A trial's setup: `{'sql': ..., 'rows': [...]}`.
  final Object? setup;

  /// A trial's checks: `[{'name': ..., 'sql': ...}]`.
  final Object? checks;

  const RunOptions({this.agent, this.ttlSeconds, this.meta, this.actAs, this.policy, this.tenant, this.mode, this.setup, this.checks});

  Map<String, Object?> _body(String intent) => _object({
        'intent': intent,
        'agent': agent,
        'ttl_seconds': ttlSeconds,
        'meta': meta,
        'act_as': actAs == null ? null : {'user_token': actAs},
        'policy': policy,
        'tenant': tenant == null ? null : {'column': tenant!.column, 'value': tenant!.value},
        'mode': mode,
        'setup': setup,
        'checks': checks,
      });
}

/// `/agents/v1`: agents, their runs, reviews, webhooks and policies.
class Agents {
  final Forkbase _c;
  Agents._(this._c);

  /// Makes an agent (service key). Its `fba_` token is in the answer, shown once.
  Future<CreatedAgent> create(String name, {String? policy}) async =>
      CreatedAgent.fromJson(await _c._map('POST', '/agents/v1/agents', body: _object({'name': name, 'policy': policy})));

  /// Every agent (service key).
  Future<List<AgentInfo>> list() async => [for (final a in _list(await _c._call('GET', '/agents/v1/agents'), 'agents')) AgentInfo.fromJson(a)];

  /// Turns an agent off: its token stops working (service key).
  Future<dynamic> disable(String name) => _c._call('DELETE', '/agents/v1/agents/${_enc(name)}');

  /// Starts a run. With the service key, [RunOptions.agent] names whose run it is.
  Future<Run> run(String intent, [RunOptions options = const RunOptions()]) async =>
      Run._(_c, RunInfo.fromJson(await _c._map('POST', '/agents/v1/runs', body: options._body(intent))));

  /// Runs [body] in a new run, then proposes it; if [body] throws, discards the run and throws again.
  Future<({T result, ProposeOutcome outcome, Run run})> withRun<T>(String intent, Future<T> Function(Run run) body,
      [RunOptions options = const RunOptions()]) async {
    final r = await run(intent, options);
    final T result;
    try {
      result = await body(r);
    } catch (_) {
      try {
        await r.discard();
      } catch (_) {}
      rethrow;
    }
    return (result: result, outcome: await r.propose(), run: r);
  }

  /// A run by its id.
  Future<Run> get(String id) async => Run._(_c, RunInfo.fromJson(await _c._map('GET', '/agents/v1/runs/${_enc(id)}')));

  /// Runs, newest first (an agent's token sees its own).
  Future<List<RunInfo>> listRuns({String? status, int? limit}) async => [
        for (final r in _list(await _c._call('GET', '/agents/v1/runs${_query({'status': status, 'limit': limit})}'), 'runs')) RunInfo.fromJson(r)
      ];

  /// Merges a held run, exactly what was held (service key: a person's decision, not an agent's).
  Future<dynamic> approve(String id) => _c._call('POST', '/agents/v1/runs/${_enc(id)}/approve');

  /// Rejects a held run; nothing merges (service key).
  Future<dynamic> reject(String id, {String? reason}) => _c._call('POST', '/agents/v1/runs/${_enc(id)}/reject', body: _object({'reason': reason}));

  /// Puts back what a merged run changed; [skipChanged] leaves rows changed since (service key).
  Future<dynamic> undo(String id, {bool skipChanged = false}) =>
      _c._call('POST', '/agents/v1/runs/${_enc(id)}/undo', body: {'skip_changed': skipChanged});

  /// Two runs' snapshots, row by row; [ignore] leaves out columns (`col` or `table.col`).
  Future<dynamic> compare(String a, String b, {List<String> ignore = const []}) =>
      _c._call('GET', '/agents/v1/compare${_query({'a': a, 'b': b, 'ignore': ignore.isEmpty ? null : ignore.join(',')})}');

  /// Events, oldest first, after a time in ms (service key).
  Future<List<AgentEvent>> events({int? after, String? run, int? limit}) async => [
        for (final e in _list(await _c._call('GET', '/agents/v1/events${_query({'after': after, 'run': run, 'limit': limit})}'), 'events'))
          AgentEvent.fromJson(e)
      ];

  /// A webhook for events (names, `run.*`, `effect.*` or `*`). Its secret is in the answer, shown once.
  Future<Webhook> createWebhook(String url, List<String> events) async =>
      Webhook.fromJson(await _c._map('POST', '/agents/v1/webhooks', body: {'url': url, 'events': events}));

  Future<List<Webhook>> webhooks() async => [for (final w in _list(await _c._call('GET', '/agents/v1/webhooks'), 'webhooks')) Webhook.fromJson(w)];

  Future<dynamic> deleteWebhook(String id) => _c._call('DELETE', '/agents/v1/webhooks/${_enc(id)}');

  /// Every merge policy with its rules (service key).
  Future<dynamic> policies() => _c._call('GET', '/agents/v1/policies');

  /// Writes `policies/<name>.toml` and applies it at once.
  Future<dynamic> savePolicy(String name, String toml) => _c._call('PUT', '/agents/v1/policies/${_enc(name)}', body: {'toml': toml});

  Future<dynamic> deletePolicy(String name) => _c._call('DELETE', '/agents/v1/policies/${_enc(name)}');

  /// Whether an open or held run would merge on its own under a policy ([name]) or a policy file's text ([toml]).
  Future<dynamic> checkPolicy(String run, {String? name, String? toml}) =>
      _c._call('POST', '/agents/v1/policies/check', body: _object({'run': run, 'name': name, 'toml': toml}));

  /// Each agent's model spend a UTC day at a time (service key).
  Future<dynamic> spend({int? days}) => _c._call('GET', '/agents/v1/spend${_query({'days': days})}');
}
