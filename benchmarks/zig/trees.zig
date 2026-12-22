const std = @import("std");

fn print(io: std.Io, comptime format: []const u8, args: anytype) !void {
    var buffer: [256]u8 = undefined;
    var writer: std.Io.File.Writer = .init(.stdout(), io, &buffer);
    try writer.interface.print(format, args);
    try writer.interface.flush();
}

const Tree = struct { left: ?*Tree, right: ?*Tree };
const gpa = std.heap.smp_allocator;

fn build(depth: i32) error{OutOfMemory}!*Tree {
    const t = try gpa.create(Tree);
    t.* = if (depth == 0) .{ .left = null, .right = null } else .{ .left = try build(depth - 1), .right = try build(depth - 1) };
    return t;
}

fn count(t: *const Tree) i32 {
    return 1 + (if (t.left) |l| count(l) else 0) + (if (t.right) |r| count(r) else 0);
}

fn destroy(t: *Tree) void {
    if (t.left) |l| destroy(l);
    if (t.right) |r| destroy(r);
    gpa.destroy(t);
}

pub fn main(init: std.process.Init) !void {
    var total: i32 = 0;
    for (0..60) |_| {
        const t = try build(16);
        defer destroy(t);
        total += count(t);
    }
    try print(init.io, "{d}\n", .{total});
}
