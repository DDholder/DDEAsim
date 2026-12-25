"""冻结后独立定义。每行依次为元件类型、正节点、负节点、参数，0 为公共参考端。"""


def sample(number, parts, category='multi-node', *, bad=None, **extra):
    return dict(id=f'B{number:02}', valid=bad is None, coverage=[category],
                parts=[p.split() for p in parts.split(',')], bad=bad, **extra)


CASES = [
    sample(1, 'Voltage a 0 17,R a b 37,R b c 41,R c 0 53,R b 0 71'),
    sample(2, 'Voltage a 0 22,R a b 19,R b 0 47,R a c 31,R c 0 11,R b c 7', 'bridge'),
    sample(3, 'Current 0 a 0.8,R a 0 43,R a b 35,R b 0 67,R b 0 13'),
    sample(4, 'Voltage a 0 9,Voltage b 0 5,R a c 83,R b c 61,R c 0 101'),
    sample(5, 'Voltage a 0 11,R a b 79,R b 0 29,Current b 0 0.03', step=(0, 15e-6, 16)),
    sample(6, 'Voltage a 0 18,R a b 21,R b 0 45,R b c 16,R c 0 34,R c d 9,R d 0 14'),
    sample(7, 'Voltage a 0 12,Switch a b,R b 0 23,Switch a c,R c 0 31,R b c 49',
           'pwm', drives=[(1, 100000, 0.4), (3, 50000, 0.65)]),
    sample(8, 'Voltage a 0 10,Switch a b,R b 0 20,R b 0 25', 'multirate',
           drives=[(1, 100000, 'ctrl2')], sense=2),
    sample(9, 'Voltage a 0 14,R a b 26,R b 0 67', 'hierarchy', child='R b 0 38'),
    sample(10, 'Voltage a 0 21,R a b 17,R b 0 39,R a c 62,R c 0 28,R c b 15,Current 0 b 0.2',
           'bridge'),
    sample(11, 'Voltage a 0 16,R a b 33,R b 0 58,R b x 7', bad=['circuit.floating_terminal', 3]),
    sample(12, 'Voltage a 0 13,R a b 28,R b 0 61', bad=['circuit.missing_ground', 0], ungrounded=True),
    sample(13, 'Voltage a 0 7,R a b 5,R b 0 18,Voltage 0 a 4', bad=['circuit.voltage_loop', 3]),
    sample(14, 'Voltage a 0 8,R a 0 48,R x y 24,R y x 33', bad=['circuit.floating_island', 2]),
    sample(15, 'Voltage a 0 19,R a 0 32,Switch a b,R b 0 74', 'pwm', bad=['model.missing_driver', 2]),
    sample(16, 'Voltage a 0 15,R a b 22,R b 0 37', 'hierarchy', child='R b 0 62,R b 0 27', supplemental=True),
]
