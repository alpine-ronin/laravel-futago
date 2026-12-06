import { Head, Link, router } from '@inertiajs/react';
import { useEffect, useRef, useState } from 'react';

type User = {
    id: number;
    name: string;
    email: string;
    owner: boolean;
    photo: string | null;
    deleted_at: string | null;
};

type Props = {
    filters: { search: string | null; role: string | null; trashed: string | null };
    users: User[];
};

export default function Index({ filters, users }: Props) {
    const [form, setForm] = useState({
        search: filters.search ?? '',
        role: filters.role ?? '',
        trashed: filters.trashed ?? '',
    });
    const firstRender = useRef(true);

    useEffect(() => {
        if (firstRender.current) {
            firstRender.current = false;
            return;
        }
        const timeout = setTimeout(() => {
            const query = Object.fromEntries(Object.entries(form).filter(([, value]) => value !== ''));
            router.get('/users', query, { preserveState: true });
        }, 150);
        return () => clearTimeout(timeout);
    }, [form]);

    return (
        <main>
            <Head title="Users" />
            <h1 className="mb-8 text-3xl font-bold">Users</h1>
            <div className="mb-6 flex items-center justify-between">
                <div className="mr-4 flex w-full max-w-md items-center gap-2">
                    <input
                        className="w-full rounded border px-4 py-2"
                        type="text"
                        name="search"
                        placeholder="Search…"
                        value={form.search}
                        onChange={(event) => setForm({ ...form, search: event.target.value })}
                    />
                    <label className="block whitespace-nowrap text-gray-700" htmlFor="role-filter">
                        Role:
                    </label>
                    <select
                        className="rounded border px-2 py-2"
                        id="role-filter"
                        value={form.role}
                        onChange={(event) => setForm({ ...form, role: event.target.value })}
                    >
                        <option value="" />
                        <option value="user">User</option>
                        <option value="owner">Owner</option>
                    </select>
                    <label className="block whitespace-nowrap text-gray-700" htmlFor="trashed-filter">
                        Trashed:
                    </label>
                    <select
                        className="rounded border px-2 py-2"
                        id="trashed-filter"
                        value={form.trashed}
                        onChange={(event) => setForm({ ...form, trashed: event.target.value })}
                    >
                        <option value="" />
                        <option value="with">With Trashed</option>
                        <option value="only">Only Trashed</option>
                    </select>
                    <button
                        type="button"
                        className="text-sm text-gray-500"
                        onClick={() => setForm({ search: '', role: '', trashed: '' })}
                    >
                        Reset
                    </button>
                </div>
                <Link className="btn-indigo" href="/users/create">
                    <span>Create</span>
                    <span className="hidden md:inline">&nbsp;User</span>
                </Link>
            </div>
            <div className="overflow-x-auto rounded-md bg-white shadow">
                <table className="w-full whitespace-nowrap">
                    <thead>
                        <tr className="text-left font-bold">
                            <th className="px-6 pt-6 pb-4">Name</th>
                            <th className="px-6 pt-6 pb-4">Email</th>
                            <th className="px-6 pt-6 pb-4" colSpan={2}>
                                Role
                            </th>
                        </tr>
                    </thead>
                    <tbody>
                        {users.map((user) => (
                            <tr key={user.id} className="focus-within:bg-gray-100 hover:bg-gray-100">
                                <td className="border-t">
                                    <Link
                                        className="flex items-center px-6 py-4 focus:text-indigo-500"
                                        href={`/users/${user.id}/edit`}
                                    >
                                        {user.photo && (
                                            <img
                                                className="-my-2 mr-2 block h-5 w-5 rounded-full"
                                                src={user.photo}
                                                alt=""
                                            />
                                        )}
                                        {user.name}
                                        {user.deleted_at && (
                                            <svg
                                                aria-hidden="true"
                                                className="ml-2 h-3 w-3 shrink-0 fill-gray-400"
                                                viewBox="0 0 20 20"
                                            >
                                                <path d="M7 2h6l1 2h4v2H2V4h4l1-2zm-2 6h10l-1 10H6L5 8zm2 1v7h1V9H7zm4 0v7h1V9h-1z" />
                                            </svg>
                                        )}
                                    </Link>
                                </td>
                                <td className="border-t">
                                    <Link
                                        className="flex items-center px-6 py-4"
                                        href={`/users/${user.id}/edit`}
                                        tabIndex={-1}
                                    >
                                        {user.email}
                                    </Link>
                                </td>
                                <td className="border-t">
                                    <Link
                                        className="flex items-center px-6 py-4"
                                        href={`/users/${user.id}/edit`}
                                        tabIndex={-1}
                                    >
                                        {user.owner ? 'Owner' : 'User'}
                                    </Link>
                                </td>
                                <td className="w-px border-t">
                                    <Link
                                        className="flex items-center px-4"
                                        href={`/users/${user.id}/edit`}
                                        tabIndex={-1}
                                    >
                                        <svg
                                            aria-hidden="true"
                                            className="block h-6 w-6 fill-gray-400"
                                            viewBox="0 0 24 24"
                                        >
                                            <path d="m9 5 7 7-7 7 1.4 1.4L19 12l-8.6-8.4L9 5z" />
                                        </svg>
                                    </Link>
                                </td>
                            </tr>
                        ))}
                        {users.length === 0 && (
                            <tr>
                                <td className="border-t px-6 py-4" colSpan={4}>
                                    No users found.
                                </td>
                            </tr>
                        )}
                    </tbody>
                </table>
            </div>
        </main>
    );
}
