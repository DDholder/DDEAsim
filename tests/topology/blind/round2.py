"""第二轮，独立于首轮样例和生产求解器。旧用例仅用于单独回归。"""
from samples import sample

CASES = [
    sample(1, 'Current 0 a 1.3,R a b 27,R a c 54,R b 0 38,R c 0 61,Current c b 0.2'),
    sample(2, 'Voltage a 0 31,R a b 33,R b 0 19,R a c 89,R c 0 52,R c b 91,R c 0 46', 'bridge'),
    sample(3, 'Voltage a 0 4,Voltage b a 8,R b c 21,R c a 57,R c 0 23,R a 0 17'),
    sample(4, 'Voltage a 0 13,R a b 59,R b c 73,R c 0 83,Current 0 b 0.24', step=(4, 18e-6, 0.31)),
    sample(5, 'Voltage a 0 25,R a b 62,R b 0 81,R a c 32,R c b 49,Current b 0 0.18', step=(1, 24e-6, 36)),
    sample(6, 'Current 0 a 1.7,R a b 8,R b c 12,R c d 53,R d 0 44,R b 0 48,R c 0 102'),
    sample(7, 'Voltage a 0 16,Voltage e 0 7,Switch a b,R b 0 29,Switch e c,R c 0 42,R b c 18',
           'pwm', drives=[(2, 125000, 0.375), (4, 50000, 0.35)]),
    sample(8, 'Voltage a 0 12,Switch a b,R b c 24,R c 0 16,R b 0 55', 'multirate',
           drives=[(1, 100000, 'ctrl2')], sense=2),
    sample(9, 'Voltage a 0 27,R a b 17,R b 0 51,Current 0 b 0.35',
           'hierarchy', child='R b x 23,R x 0 22'),
    sample(10, 'Voltage a 0 19,R a b 42,R b 0 37,R a c 97,R c 0 54,R b c 13,Current c 0 0.04',
           'bridge', step=(0, 27e-6, 7)),
    sample(11, 'Current 0 a 0.4,R a b 57,R b 0 42,R a c 19,R c x 82', bad=['circuit.floating_terminal', 4]),
    sample(12, 'Voltage a 0 23,R a b 38,R b c 12,R c 0 28,Current b c 0.1',
           bad=['circuit.missing_ground', 0], ungrounded=True),
    sample(13, 'Voltage a 0 11,Voltage b a 3,R b 0 63,Voltage b 0 17,R a 0 35', bad=['circuit.voltage_loop', 3]),
    sample(14, 'Current 0 a 0.5,R a 0 51,R x y 34,R y z 49,R z x 17', bad=['circuit.floating_island', 2]),
    sample(15, 'Voltage a 0 28,R a c 42,Switch c b,R b 0 91,R a 0 36', 'pwm',
           bad=['circuit.floating_terminal', 2], bad_pin='drive'),
]
for case in CASES:
    case['id'] = 'D' + case['id'][1:]
