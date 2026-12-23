struct Body { x: f64, y: f64, z: f64, vx: f64, vy: f64, vz: f64, mass: f64 }
const SM: f64 = 4.0 * std::f64::consts::PI * std::f64::consts::PI;
const D: f64 = 365.24;

fn bodies() -> Vec<Body> {
    let b = |x, y, z, vx: f64, vy: f64, vz: f64, m: f64| Body { x, y, z, vx: vx * D, vy: vy * D, vz: vz * D, mass: m * SM };
    let mut v = vec![
        b(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0),
        b(4.84143144246472090e+00, -1.16032004402742839e+00, -1.03622044471123109e-01, 1.66007664274403694e-03, 7.69901118419740425e-03, -6.90460016972063023e-05, 9.54791938424326609e-04),
        b(8.34336671824457987e+00, 4.12479856412430479e+00, -4.03523417114321381e-01, -2.76742510726241904e-03, 4.99852801234917238e-03, 2.30417297573763929e-05, 2.85885980666130812e-04),
        b(1.28943695621391310e+01, -1.51111514016986312e+01, -2.23307578892655734e-01, 2.96460137564761618e-03, 2.37847173959480950e-03, -2.96589568540237556e-05, 4.36624404335156298e-05),
        b(1.53796971148509165e+01, -2.59193146099879641e+01, 1.79258772950371181e-01, 2.68067772490389322e-03, 1.62824170038242295e-03, -9.51592254519715870e-05, 5.15138902046611451e-05),
    ];
    let (mut px, mut py, mut pz) = (0.0, 0.0, 0.0);
    for b in &v { px += b.vx * b.mass; py += b.vy * b.mass; pz += b.vz * b.mass; }
    v[0].vx = -px / SM;
    v[0].vy = -py / SM;
    v[0].vz = -pz / SM;
    v
}

fn energy(bs: &[Body]) -> f64 {
    let mut e = 0.0;
    for (i, b) in bs.iter().enumerate() {
        e += 0.5 * b.mass * (b.vx * b.vx + b.vy * b.vy + b.vz * b.vz);
        for c in &bs[i + 1..] {
            let (dx, dy, dz) = (b.x - c.x, b.y - c.y, b.z - c.z);
            e -= b.mass * c.mass / (dx * dx + dy * dy + dz * dz).sqrt();
        }
    }
    e
}

fn advance(bs: &mut Vec<Body>, dt: f64) {
    let n = bs.len();
    for i in 0..n {
        for j in i + 1..n {
            let (dx, dy, dz) = (bs[i].x - bs[j].x, bs[i].y - bs[j].y, bs[i].z - bs[j].z);
            let d2 = dx * dx + dy * dy + dz * dz;
            let mag = dt / (d2 * d2.sqrt());
            let (mi, mj) = (bs[i].mass * mag, bs[j].mass * mag);
            bs[i].vx -= dx * mj;
            bs[i].vy -= dy * mj;
            bs[i].vz -= dz * mj;
            bs[j].vx += dx * mi;
            bs[j].vy += dy * mi;
            bs[j].vz += dz * mi;
        }
    }
    for b in bs { b.x += dt * b.vx; b.y += dt * b.vy; b.z += dt * b.vz; }
}

fn main() {
    let steps: i64 = std::env::args().nth(1).unwrap().parse().unwrap();
    let mut bs = bodies();
    println!("{:.9}", energy(&bs));
    for _ in 0..steps { advance(&mut bs, 0.01); }
    println!("{:.9}", energy(&bs));
}
