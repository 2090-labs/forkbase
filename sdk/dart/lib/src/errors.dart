part of '../forkbase.dart';

/// A failed call: the HTTP status, and the server's `code` and `message` (`{"code", "message"}`, or Supabase's
/// `{"error", "message"}`). [body] is everything the server answered.
class ForkbaseException implements Exception {
  final int status;
  final String code;
  final String message;
  final Object? body;

  const ForkbaseException(this.status, this.code, this.message, [this.body]);

  factory ForkbaseException._from(String method, String path, int status, dynamic body) {
    final d = body is Map ? body : const {};
    final code = (d['code'] ?? d['error'] ?? 'error').toString();
    final said = d['message'] ?? d['error_description'] ?? (body is String ? body : '');
    return ForkbaseException(status, code, '$method $path: $status $said'.trim(), body);
  }

  @override
  String toString() => 'ForkbaseException($status $code): $message';
}
