const std = @import("std");

fn print(io: std.Io, comptime format: []const u8, args: anytype) !void {
    var buffer: [256]u8 = undefined;
    var writer: std.Io.File.Writer = .init(.stdout(), io, &buffer);
    try writer.interface.print(format, args);
    try writer.interface.flush();
}

pub fn main(init: std.process.Init) !void {
    const gpa = std.heap.smp_allocator;
    const n = 700;
    const a = try gpa.alloc(f64, n * n);
    defer gpa.free(a);
    const b = try gpa.alloc(f64, n * n);
    defer gpa.free(b);
    const c = try gpa.alloc(f64, n * n);
    defer gpa.free(c);
    @memset(c, 0);
    for (0..n) |i| {
        for (0..n) |j| {
            a[i * n + j] = @floatFromInt(i * j % 7 + 1);
            b[i * n + j] = @floatFromInt((i + j) % 5 + 1);
        }
    }
    for (0..n) |i| {
        for (0..n) |k| {
            const x = a[i * n + k];
            for (0..n) |j| c[i * n + j] += x * b[k * n + j];
        }
    }
    var sum: f64 = 0;
    for (c) |x| sum += x;
    try print(init.io, "{d:.0}\n", .{sum});
}
