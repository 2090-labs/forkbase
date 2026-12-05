part of '../forkbase.dart';

/// A run of an eval suite on the server.
class EvalRun {
  final String id;
  final String suite;
  final String function;
  final int? version;

  /// `running`, `passed`, `failed`, `stopped`, `error` or `interrupted`.
  final String status;
  final int total;
  final int passed;
  final int failed;
  final int skipped;
  final double? costUsd;
  final String? error;
  final String? startedBy;
  final int startedAt;
  final int? endedAt;

  /// Each case's result, when the run is read on its own.
  final List<EvalCaseResult>? results;

  EvalRun.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        suite = _req(j, 'suite'),
        function = _req(j, 'function'),
        version = _int(j, 'version'),
        status = _req(j, 'status'),
        total = _int(j, 'total') ?? 0,
        passed = _int(j, 'passed') ?? 0,
        failed = _int(j, 'failed') ?? 0,
        skipped = _int(j, 'skipped') ?? 0,
        costUsd = _double(j, 'cost_usd'),
        error = _opt(j, 'error'),
        startedBy = _opt(j, 'started_by'),
        startedAt = _int(j, 'started_at') ?? 0,
        endedAt = _int(j, 'ended_at'),
        results = j['results'] is List ? [for (final r in _list(j, 'results')) EvalCaseResult.fromJson(r)] : null;
}

/// One case of an eval run.
class EvalCaseResult {
  final int idx;
  final String name;

  /// `pending`, `running`, `passed`, `failed` or `skipped`.
  final String status;
  final int passed;
  final int repeats;
  final List<dynamic> failures;
  final List<dynamic> jobs;

  /// Its trials' run ids.
  final List<dynamic> runs;
  final double? costUsd;
  final double seconds;

  EvalCaseResult.fromJson(Map<String, dynamic> j)
      : idx = _int(j, 'idx') ?? 0,
        name = _req(j, 'name'),
        status = _req(j, 'status'),
        passed = _int(j, 'passed') ?? 0,
        repeats = _int(j, 'repeats') ?? 0,
        failures = _opt<List>(j, 'failures') ?? const [],
        jobs = _opt<List>(j, 'jobs') ?? const [],
        runs = _opt<List>(j, 'runs') ?? const [],
        costUsd = _double(j, 'cost_usd'),
        seconds = _double(j, 'seconds') ?? 0;
}

/// A suite, with its latest runs.
class EvalSuite {
  final String name;
  final String function;
  final int cases;
  final String? updatedBy;
  final int updatedAt;
  final List<EvalRun> runs;

  EvalSuite.fromJson(Map<String, dynamic> j)
      : name = _req(j, 'name'),
        function = _req(j, 'function'),
        cases = _int(j, 'cases') ?? 0,
        updatedBy = _opt(j, 'updated_by'),
        updatedAt = _int(j, 'updated_at') ?? 0,
        runs = j['runs'] is List ? [for (final r in _list(j, 'runs')) EvalRun.fromJson(r)] : const [];
}

/// `/evals/v1`: eval suites kept and run on the server (service key; members by role).
class Evals {
  final Forkbase _c;
  Evals._(this._c);

  /// Every suite with its last 12 runs.
  Future<List<EvalSuite>> suites() async => [for (final s in _list(await _c._call('GET', '/evals/v1/suites'), 'suites')) EvalSuite.fromJson(s)];

  /// One suite: its file (`body`), its cases (`case_list`) and its runs.
  Future<Map<String, dynamic>> suite(String name) => _c._map('GET', '/evals/v1/suites/${_enc(name)}');

  /// Saves a suite from its TOML text; it is checked as it is saved.
  Future<dynamic> save(String name, String toml) => _c._call('PUT', '/evals/v1/suites/${_enc(name)}', body: {'body': toml});

  /// Deletes a suite and its runs.
  Future<void> delete(String name) async => await _c._call('DELETE', '/evals/v1/suites/${_enc(name)}');

  /// Starts a run of a suite (against the deployed code, or a [version]); it answers at once, `running`.
  Future<EvalRun> start(String suite, {int? version}) async =>
      EvalRun.fromJson(await _c._map('POST', '/evals/v1/suites/${_enc(suite)}/runs', body: _object({'version': version})));

  /// Runs, newest first.
  Future<List<EvalRun>> runs({String? suite, int? limit}) async =>
      [for (final r in _list(await _c._call('GET', '/evals/v1/runs${_query({'suite': suite, 'limit': limit})}'), 'runs')) EvalRun.fromJson(r)];

  /// A run with each case's result.
  Future<EvalRun> run(String id) async => EvalRun.fromJson(await _c._map('GET', '/evals/v1/runs/${_enc(id)}'));

  /// No more cases start; the one in progress ends first.
  Future<dynamic> stop(String id) => _c._call('POST', '/evals/v1/runs/${_enc(id)}/stop');

  /// Two runs case by case: `summary` (`fixed`, `broken`, `changed_outcomes`) and `cases`.
  Future<Map<String, dynamic>> compare(String a, String b, {List<String> ignore = const []}) =>
      _c._map('GET', '/evals/v1/compare${_query({'a': a, 'b': b, 'ignore': ignore.isEmpty ? null : ignore.join(',')})}');

  /// Polls a run until it is no longer running.
  Future<EvalRun> waitFor(String id, {Duration interval = const Duration(seconds: 2), Duration timeout = const Duration(minutes: 30)}) async {
    final end = DateTime.now().add(timeout);
    while (true) {
      final r = await run(id);
      if (r.status != 'running' && r.status != 'stopping') return r;
      if (DateTime.now().isAfter(end)) {
        throw ForkbaseException(0, 'timeout', 'eval run $id is still ${r.status} after ${timeout.inSeconds} s');
      }
      await Future<void>.delayed(interval);
    }
  }
}
