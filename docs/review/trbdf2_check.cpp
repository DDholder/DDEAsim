// Standalone math checks for the architecture review. No DDEAsim dependency.
// Compile with clang++ -std=c++17 -O2 trbdf2_check.cpp -o trbdf2_check.exe
#include <cmath>
#include <complex>
#include <cstdio>

// y' = lambda*y, z = h*lambda. For the negative control only, factor_z
// deliberately uses a previous step size, simulating an invalid LU cache hit.
template<class T>
T amplification(T z, T factor_z) {
    const double gamma = 2.0 - std::sqrt(2.0);
    const double a = gamma / 2.0;
    const T denominator = 1.0 - a * factor_z;
    const T stage = (1.0 + a * z) / denominator;
    const double b = 1.0 / (gamma * (2.0 - gamma));
    return (b * stage + (1.0 - b)) / denominator;
}

int main() {
    // RC discharge, V0=1 V, time normalized by R*C. Same circuit, two steps.
    const double z1 = -0.1, z2 = -0.01;
    const double first = amplification(z1, z1);
    const double correct = first * amplification(z2, z2);
    const double stale = first * amplification(z2, z1);
    const double exact = std::exp(z1 + z2);
    std::printf("RC exact=%.9f fresh=%.9f stale=%.9f V\n", exact, correct, stale);
    std::printf("absolute relative error: fresh=%.6f%% stale=%.6f%%\n",
                100 * std::abs(correct / exact - 1), 100 * std::abs(stale / exact - 1));
    if (!(std::abs(correct / exact - 1) < 1e-4 && std::abs(stale / exact - 1) > 0.01))
        return 1;

    // LC eigenmode y'=i*omega*y. Exact magnitude=1, unwrapped phase=omega*t.
    constexpr int cycles = 100;
    const double pi = std::acos(-1.0);
    std::puts("steps/period, amplitude loss (%), unwrapped phase error (deg)");
    double last_loss = 100, last_lag = 1e9;
    for (int n : {20, 50, 100, 200}) {
        const std::complex<double> z(0, 2 * pi / n);
        const auto r = amplification(z, z);
        const double loss = 100 * (1 - std::pow(std::abs(r), cycles * n));
        const double lag = (z.imag() - std::arg(r)) * cycles * n * 180 / pi;
        std::printf("%d, %.6f, %.6f\n", n, loss, -lag);
        if (!(loss > 0 && loss < last_loss && lag > 0 && lag < last_lag))
            return 2;
        last_loss = loss;
        last_lag = lag;
    }
}
