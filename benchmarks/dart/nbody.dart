import 'dart:math';

class Body {
  double x, y, z, vx, vy, vz;
  final double mass;
  Body(this.x, this.y, this.z, this.vx, this.vy, this.vz, this.mass);
}

double energy(List<Body> bodies) {
  var e = 0.0;
  for (var i = 0; i < bodies.length; i++) {
    final b = bodies[i];
    e += 0.5 * b.mass * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
    for (var j = i + 1; j < bodies.length; j++) {
      final c = bodies[j];
      final dx = b.x - c.x, dy = b.y - c.y, dz = b.z - c.z;
      e -= b.mass * c.mass / sqrt(dx * dx + dy * dy + dz * dz);
    }
  }
  return e;
}

void advance(List<Body> bodies, double dt) {
  for (var i = 0; i < bodies.length; i++) {
    final b = bodies[i];
    for (var j = i + 1; j < bodies.length; j++) {
      final c = bodies[j];
      final dx = b.x - c.x, dy = b.y - c.y, dz = b.z - c.z;
      final d2 = dx * dx + dy * dy + dz * dz;
      final mag = dt / (d2 * sqrt(d2));
      final mi = b.mass * mag, mj = c.mass * mag;
      b.vx -= dx * mj;
      b.vy -= dy * mj;
      b.vz -= dz * mj;
      c.vx += dx * mi;
      c.vy += dy * mi;
      c.vz += dz * mi;
    }
  }
  for (final b in bodies) {
    b.x += dt * b.vx;
    b.y += dt * b.vy;
    b.z += dt * b.vz;
  }
}

void main() {
  final bodies = [
        Body(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 39.47841760435743),
        Body(4.841431442464721, -1.1603200440274284, -0.10362204447112311, 0.606326392995832, 2.81198684491626, -0.02521836165988763, 0.03769367487038949),
        Body(8.34336671824458, 4.124798564124305, -0.4035234171141518, -1.0107743461765257, 1.8256623712304119, 0.008415761376584154, 0.011286326131968767),
        Body(12.894369562139131, -15.111151401698631, -0.22330757889265573, 1.0827910064415354, 0.8687130181696082, -0.010832637401363636, 0.0017237240570597112),
        Body(15.379697114850917, -25.919314609987964, 0.17925877295037118, 0.979090732243898, 0.5946989986476762, -0.034755955504078104, 0.0020336868699246304),
  ];
  var px = 0.0, py = 0.0, pz = 0.0;
  for (final b in bodies) {
    px += b.vx * b.mass;
    py += b.vy * b.mass;
    pz += b.vz * b.mass;
  }
  final sun = bodies[0];
  sun.vx = -px / sun.mass;
  sun.vy = -py / sun.mass;
  sun.vz = -pz / sun.mass;
  print(energy(bodies).toStringAsFixed(9));
  for (var i = 0; i < 4000000; i++) {
    advance(bodies, 0.01);
  }
  print(energy(bodies).toStringAsFixed(9));
}
