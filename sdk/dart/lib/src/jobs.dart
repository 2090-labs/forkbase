part of '../forkbase.dart';

/// A job: one invocation of a function.
class Job {
  final String id;
  final String function;
  final int? version;

  /// `queued`, `running`, `succeeded`, `failed`, `cancelled`, ...
  final String status;
  final dynamic payload;
  final dynamic result;
  final String? error;
  final int? attempts;
  final int? maxAttempts;
  final int? runAt;
  final String? source;

  /// An agent function's run.
  final String? run;

  /// `live`, `dry`, `eval` or `replay`.
  final String? mode;
  final int? createdAt;
  final int? updatedAt;
  final int? finishedAt;

  /// The whole answer (with a job read on its own: every attempt and its steps).
  final Map<String, dynamic> raw;

  Job.fromJson(Map<String, dynamic> j)
      : id = _req(j, 'id'),
        function = _req(j, 'function'),
        version = _int(j, 'version'),
        status = _req(j, 'status'),
        payload = j['payload'],
        result = j['result'],
        error = _opt(j, 'error'),
        attempts = _int(j, 'attempts'),
        maxAttempts = _int(j, 'max_attempts'),
        runAt = _int(j, 'run_at'),
        source = _opt(j, 'source'),
        run = _opt(j, 'run'),
        mode = _opt(j, 'mode'),
        createdAt = _int(j, 'created_at'),
        updatedAt = _int(j, 'updated_at'),
        finishedAt = _int(j, 'finished_at'),
        raw = j;
}

/// A function to deploy: [files] (or one [source] with [runtime]), and its limits.
class FunctionSpec {
  final String name;
  final Map<String, String>? files;
  final String? source;

  /// `node` or `python`, with [source].
  final String? runtime;
  final String? entry;
  final Map<String, String>? env;
  final int? timeoutSeconds;
  final int? memoryMb;
  final int? maxAttempts;
  final int? concurrency;

  /// An agent: its jobs work in a world of that agent's and propose when they end well.
  final String? agent;

  /// Anything else the server takes (`http`, ...).
  final Map<String, Object?> extra;

  const FunctionSpec(this.name,
      {this.files,
      this.source,
      this.runtime,
      this.entry,
      this.env,
      this.timeoutSeconds,
      this.memoryMb,
      this.maxAttempts,
      this.concurrency,
      this.agent,
      this.extra = const {}});

  Map<String, Object?> toJson() => {
        ..._object({
          'name': name,
          'files': files,
          'source': source,
          'runtime': runtime,
          'entry': entry,
          'env': env,
          'timeout_s': timeoutSeconds,
          'memory_mb': memoryMb,
          'max_attempts': maxAttempts,
          'concurrency': concurrency,
          'agent': agent,
        }),
        ...extra,
      };
}

/// `/jobs/v1` (service key): functions, jobs, schedules and triggers.
class Jobs {
  final Forkbase _c;
  Jobs._(this._c);

  /// The runtimes this server found.
  Future<dynamic> runtimes() => _c._call('GET', '/jobs/v1/runtimes');

  /// Deploys a function; deploying a name again makes a new version.
  Future<dynamic> deploy(FunctionSpec fn) => _c._call('POST', '/jobs/v1/functions', body: fn.toJson());

  Future<List<dynamic>> functions() async => (await _c._map('GET', '/jobs/v1/functions'))['functions'] as List? ?? const [];

  Future<dynamic> function(String name) => _c._call('GET', '/jobs/v1/functions/${_enc(name)}');

  /// Changes a function's settings without new files.
  Future<dynamic> updateFunction(String name, Map<String, Object?> patch) => _c._call('PATCH', '/jobs/v1/functions/${_enc(name)}', body: patch);

  Future<dynamic> deleteFunction(String name) => _c._call('DELETE', '/jobs/v1/functions/${_enc(name)}');

  /// Starts a job. With [wait] (seconds, up to 60), the answer is the job as it ended (or as it is when the wait is
  /// over). [mode] `dry` tries an agent function without merging (with [setup] and [checks]).
  Future<Job> invoke(String name,
      {Object? payload,
      int? delaySeconds,
      DateTime? runAt,
      String? idempotencyKey,
      int? wait,
      String? mode,
      Object? setup,
      Object? checks}) async {
    final body = {
      'payload': payload,
      ..._object({
        'delay_s': delaySeconds,
        'run_at': runAt?.millisecondsSinceEpoch,
        'idempotency_key': idempotencyKey,
        'mode': mode,
        'setup': setup,
        'checks': checks,
      }),
    };
    final path = '/jobs/v1/functions/${_enc(name)}/invoke${_query({'wait': wait})}';
    final secs = (wait ?? 0) + 30;
    return Job.fromJson(await _c._map('POST', path, body: body, timeout: Duration(seconds: secs > 120 ? secs : 120)));
  }

  /// A job, with every attempt (and the end of its output) and its steps in [Job.raw].
  Future<Job> get(String id) async => Job.fromJson(await _c._map('GET', '/jobs/v1/jobs/${_enc(id)}'));

  /// Jobs, newest first.
  Future<List<Job>> list({String? function, String? status, int? before, int? limit}) async => [
        for (final j in _list(await _c._call('GET', '/jobs/v1/jobs${_query({'function': function, 'status': status, 'before': before, 'limit': limit})}'), 'jobs'))
          Job.fromJson(j)
      ];

  Future<dynamic> cancel(String id) => _c._call('POST', '/jobs/v1/jobs/${_enc(id)}/cancel');

  Future<dynamic> retry(String id) => _c._call('POST', '/jobs/v1/jobs/${_enc(id)}/retry');

  /// Runs a past job again as a trial, by its run, and compares it with the original.
  Future<dynamic> replay(String run, {int? version, String? function, Object? checks, int? wait}) {
    final secs = (wait ?? 0) + 30;
    return _c._call('POST', '/jobs/v1/replay${_query({'wait': wait})}',
        body: _object({'run': run, 'version': version, 'function': function, 'checks': checks}), timeout: Duration(seconds: secs > 120 ? secs : 120));
  }

  /// A cron schedule (UTC) for a function: `*/5 * * * *`, `@daily`, `@every 10m`.
  Future<dynamic> schedule(String function, String cron, {Object? payload}) =>
      _c._call('POST', '/jobs/v1/schedules', body: {'function': function, 'cron': cron, 'payload': payload});

  Future<List<dynamic>> schedules() async => (await _c._map('GET', '/jobs/v1/schedules'))['schedules'] as List? ?? const [];

  Future<dynamic> deleteSchedule(String id) => _c._call('DELETE', '/jobs/v1/schedules/${_enc(id)}');

  /// Starts a schedule's job now.
  Future<dynamic> runSchedule(String id) => _c._call('POST', '/jobs/v1/schedules/${_enc(id)}/run');

  /// A trigger: `{'function', 'table' | 'event', 'ops'?, ...}` (see the Jobs docs).
  Future<dynamic> createTrigger(Map<String, Object?> trigger) => _c._call('POST', '/jobs/v1/triggers', body: trigger);

  Future<List<dynamic>> triggers() async => (await _c._map('GET', '/jobs/v1/triggers'))['triggers'] as List? ?? const [];

  Future<dynamic> deleteTrigger(String id) => _c._call('DELETE', '/jobs/v1/triggers/${_enc(id)}');
}
