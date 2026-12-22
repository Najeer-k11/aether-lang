const std = @import("std");

fn print(io: std.Io, comptime format: []const u8, args: anytype) !void {
    var buffer: [256]u8 = undefined;
    var writer: std.Io.File.Writer = .init(.stdout(), io, &buffer);
    try writer.interface.print(format, args);
    try writer.interface.flush();
}

fn a(i: usize, j: usize) f64 {
    return 1.0 / @as(f64, @floatFromInt((i + j) * (i + j + 1) / 2 + i + 1));
}

fn times(v: []const f64, out: []f64) void {
    for (out, 0..) |*o, i| {
        var sum: f64 = 0;
        for (v, 0..) |x, j| sum += a(i, j) * x;
        o.* = sum;
    }
}

fn timesTransposed(v: []const f64, out: []f64) void {
    for (out, 0..) |*o, i| {
        var sum: f64 = 0;
        for (v, 0..) |x, j| sum += a(j, i) * x;
        o.* = sum;
    }
}

pub fn main(init: std.process.Init) !void {
    const gpa = std.heap.smp_allocator;
    const n = 2000;
    const u = try gpa.alloc(f64, n);
    defer gpa.free(u);
    const v = try gpa.alloc(f64, n);
    defer gpa.free(v);
    const t = try gpa.alloc(f64, n);
    defer gpa.free(t);
    @memset(u, 1);
    for (0..10) |_| {
        times(u, t);
        timesTransposed(t, v);
        times(v, t);
        timesTransposed(t, u);
    }
    var uv: f64 = 0;
    var vv: f64 = 0;
    for (u, v) |x, y| {
        uv += x * y;
        vv += y * y;
    }
    try print(init.io, "{d:.9}\n", .{@sqrt(uv / vv)});
}
