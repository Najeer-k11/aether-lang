const std = @import("std");

fn print(io: std.Io, comptime format: []const u8, args: anytype) !void {
    var buffer: [256]u8 = undefined;
    var writer: std.Io.File.Writer = .init(.stdout(), io, &buffer);
    try writer.interface.print(format, args);
    try writer.interface.flush();
}

pub fn main(init: std.process.Init) !void {
    const gpa = std.heap.smp_allocator;
    var m: std.StringHashMap(i32) = .init(gpa);
    defer m.deinit();
    var x: i64 = 42;
    for (0..2_000_000) |_| {
        x = @mod(x * 1103515245 + 12345, 2147483648);
        var buffer: [32]u8 = undefined;
        const word = try std.fmt.bufPrint(&buffer, "word{d}", .{@mod(@divTrunc(x, 64), 100_000)});
        const entry = try m.getOrPut(word);
        if (!entry.found_existing) {
            entry.key_ptr.* = try gpa.dupe(u8, word);
            entry.value_ptr.* = 0;
        }
        entry.value_ptr.* += 1;
    }
    var length: usize = 0;
    var most: i32 = 0;
    var it = m.iterator();
    while (it.next()) |entry| {
        length += entry.key_ptr.len;
        most = @max(most, entry.value_ptr.*);
        gpa.free(entry.key_ptr.*);
    }
    try print(init.io, "{d} {d} {d}\n", .{ m.count(), length, most });
}
